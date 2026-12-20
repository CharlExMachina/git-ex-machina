//! The fake's GraphQL answers, by operation name: the queries and mutations the app's GitHub
//! client sends, answered in GitHub's shapes from the hub's state.

use serde_json::{Value, json};

use super::{CheckData, CommentData, Person, PullData, Reporter, ReviewData, SentComment, State, ThreadData, Verdict};

pub(super) fn find<'a>(s: &'a State, owner: &str, name: &str, number: u64) -> Option<&'a PullData> {
    s.repos.iter().find(|(o, n, _)| o == owner && n == name)?.2.iter().find(|p| p.number == number)
}

pub(super) fn find_mut<'a>(s: &'a mut State, owner: &str, name: &str, number: u64) -> Option<&'a mut PullData> {
    s.repos.iter_mut().find(|(o, n, _)| o == owner && n == name)?.2.iter_mut().find(|p| p.number == number)
}

fn error(message: &str) -> Value {
    json!({ "errors": [{ "message": message }] })
}

pub(super) fn answer(s: &mut State, body: &str) -> Value {
    let Ok(req) = serde_json::from_str::<Value>(body) else { return error("Problems parsing JSON") };
    let vars = &req["variables"];
    let str_var = |k: &str| vars[k].as_str().unwrap_or_default().to_owned();
    match req["operationName"].as_str().unwrap_or_default() {
        "Viewer" => json!({ "data": { "viewer": person(&s.viewer) } }),
        "Pulls" => {
            let Some((_, _, pulls)) = s.repos.iter().find(|(o, n, _)| *o == str_var("owner") && *n == str_var("name"))
            else {
                return error("Could not resolve to a Repository");
            };
            let (owner, name) = (str_var("owner"), str_var("name"));
            let query = req["query"].as_str().unwrap_or_default();
            // Each list is GitHub's first page, newest first: as far as the world knows, the
            // last updated are the last opened.
            let page = |merged: bool, alias: &str| -> Vec<Value> {
                let mut these: Vec<&PullData> = pulls.iter().filter(|p| p.merged == merged).collect();
                these.sort_by_key(|p| std::cmp::Reverse(p.created));
                these.iter().take(first(query, alias)).map(|p| summary(&owner, &name, p)).collect()
            };
            json!({ "data": { "repository": { "open": { "nodes": page(false, "open") },
                "merged": { "nodes": page(true, "merged") } } } })
        }
        "Proposed" | "ProposedPage" => {
            let (owner, name) = (str_var("owner"), str_var("name"));
            let Some((_, _, pulls)) = s.repos.iter().find(|(o, n, _)| *o == owner && *n == name) else {
                return error("Could not resolve to a Repository");
            };
            let query = req["query"].as_str().unwrap_or_default();
            let mut repo = serde_json::Map::new();
            let questions = match vars["branch"].as_str() {
                Some(branch) => vec![("pullRequests".into(), branch.to_owned())],
                None => asked(vars),
            };
            let skip = str_var("after").parse::<usize>().unwrap_or(0);
            for (alias, branch) in questions {
                let bound = first(query, &alias);
                let proposals: Vec<_> = pulls.iter().filter(|p| p.head_ref == branch).collect();
                let nodes: Vec<_> = proposals
                    .iter()
                    .skip(skip)
                    .take(bound)
                    .map(|p| json!({ "isCrossRepository": p.fork_owner.is_some() }))
                    .collect();
                let end = skip + nodes.len();
                let page = json!({ "hasNextPage": end < proposals.len(), "endCursor": end.to_string() });
                repo.insert(alias, json!({ "nodes": nodes, "pageInfo": page }));
            }
            json!({ "data": { "repository": repo } })
        }
        "LandedBy" => {
            let (owner, name) = (str_var("owner"), str_var("name"));
            let mut repo = serde_json::Map::new();
            for (alias, oid) in asked(vars) {
                repo.insert(alias, associated(s, &owner, &name, &oid));
            }
            json!({ "data": { "repository": repo } })
        }
        "Pull" => {
            let (owner, name) = (str_var("owner"), str_var("name"));
            let checks = bound(req["query"].as_str().unwrap_or_default(), "contexts(");
            match find(s, &owner, &name, vars["number"].as_u64().unwrap_or(0)) {
                Some(p) => json!({ "data": { "repository": { "pullRequest": pull(s, &owner, &name, p, checks) } } }),
                None => json!({ "data": { "repository": { "pullRequest": null } } }),
            }
        }
        "OpenPulls" => {
            let (owner, name) = (str_var("owner"), str_var("name"));
            let Some((_, _, pulls)) = s.repos.iter().find(|(o, n, _)| *o == owner && *n == name) else {
                return error("Could not resolve to a Repository");
            };
            let mut open: Vec<&PullData> = pulls.iter().filter(|p| !p.merged).collect();
            open.sort_by_key(|p| p.created);
            // One page, as GitHub cuts them: `first` pull requests after the cursor, here a position.
            let Some(first) = vars["first"].as_u64().and_then(|n| usize::try_from(n).ok()) else {
                return error("You must provide a `first` or `last` value to paginate the `pullRequests` connection.");
            };
            let from = match vars["after"].as_str().map(str::parse::<usize>) {
                None => 0,
                Some(Ok(n)) => n,
                Some(Err(_)) => return error("`after` does not appear to be a valid cursor."),
            };
            let checks = bound(req["query"].as_str().unwrap_or_default(), "contexts(");
            let nodes: Vec<Value> =
                open.iter().skip(from).take(first).map(|p| pull(s, &owner, &name, p, checks)).collect();
            let end = from + nodes.len();
            let page =
                json!({ "hasNextPage": end < open.len(), "endCursor": (!nodes.is_empty()).then(|| end.to_string()) });
            json!({ "data": { "repository": { "pullRequests": { "nodes": nodes, "pageInfo": page } } } })
        }
        "CheckPage" => {
            let id = str_var("id");
            let found = s.repos.iter().find_map(|(o, n, pulls)| {
                pulls.iter().find(|p| rollup_id(o, n, p) == id).map(|p| (o.as_str(), n.as_str(), p))
            });
            // The world keeps checks only for each pull request's head, so an older head's rollup is gone.
            let Some((owner, name, p)) = found else { return json!({ "data": { "node": null } }) };
            let (repo, number) = (format!("{owner}/{name}"), p.number);
            if let Some((_, _, served)) = s.looping.iter_mut().find(|(r, n, _)| *r == repo && *n == number) {
                *served += 1;
                if *served > 100 {
                    return error("the world's GitHub gave up answering the same page of checks");
                }
            }
            let Ok(from) = str_var("after").parse::<usize>() else {
                return error("`after` does not appear to be a valid cursor.");
            };
            let first = bound(req["query"].as_str().unwrap_or_default(), "contexts(");
            json!({ "data": { "node": { "contexts": contexts(s, owner, name, p, from, first) } } })
        }
        "AddReview" => add_review(s, vars),
        "ReplyToThread" => reply(s, vars),
        "SubmitReview" => submit(s, vars),
        "MergePull" => merge(s, vars),
        other => error(&format!("the world's GitHub doesn't answer {other:?}")),
    }
}

/// How many nodes the query asks of the connection aliased `alias`: `alias: pullRequests(…, first: 30, …)`.
fn first(query: &str, alias: &str) -> usize {
    let pattern = if alias == "pullRequests" { "pullRequests(".to_owned() } else { format!("{alias}: pullRequests(") };
    bound(query, &pattern)
}

/// How many nodes the query asks of the first connection written `pattern`, `contexts(`, by its
/// `first:`; 0 when it doesn't say.
fn bound(query: &str, pattern: &str) -> usize {
    let Some(at) = query.find(pattern) else { return 0 };
    let rest = &query[at..];
    let args = &rest[..rest.find(')').unwrap_or(rest.len())];
    let Some(n) = args.split("first:").nth(1) else { return 0 };
    n.trim_start().split(|c: char| !c.is_ascii_digit()).next().and_then(|d| d.parse().ok()).unwrap_or(0)
}

/// A query's aliased questions, `a0`, `a1`, …, each with its variable: the app asks one per
/// worktree branch, or per commit, this way.
fn asked(vars: &Value) -> Vec<(String, String)> {
    let mut out: Vec<(usize, String)> = vars
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| Some((k.strip_prefix('a')?.parse().ok()?, v.as_str()?.to_owned())))
        .collect();
    out.sort();
    out.into_iter().map(|(i, v)| (format!("a{i}"), v)).collect()
}

/// A commit as GitHub's `object(oid:)` answers it, with the pull requests associated with it:
/// the merged one whose merge made it, and, while it isn't on the default branch, the open ones
/// whose branch holds it. Oldest first, as GitHub orders them; null for a commit it hasn't.
fn associated(s: &State, owner: &str, name: &str, oid: &str) -> Value {
    let bare = s.remotes.join("github.com").join(owner).join(format!("{name}.git"));
    let git = |args: &[&str]| gxm_core::git::run(&s.env, &bare, args).is_ok();
    if !git(&["cat-file", "-e", &format!("{oid}^{{commit}}")]) {
        return Value::Null;
    }
    let Some((_, _, pulls)) = s.repos.iter().find(|(o, n, _)| o == owner && n == name) else { return Value::Null };
    let on_main = git(&["merge-base", "--is-ancestor", oid, "refs/heads/main"]);
    let mut with: Vec<&PullData> = pulls
        .iter()
        .filter(|p| match p.merged {
            true => p.merge_commit.as_deref() == Some(oid),
            false => !on_main && git(&["merge-base", "--is-ancestor", oid, &p.head_sha]),
        })
        .collect();
    with.sort_by_key(|p| p.created);
    let nodes: Vec<Value> = with
        .iter()
        .map(|p| {
            json!({ "number": p.number, "state": if p.merged { "MERGED" } else { "OPEN" },
                    "mergeCommit": p.merge_commit.as_ref().map(|oid| json!({ "oid": oid })) })
        })
        .collect();
    json!({ "associatedPullRequests": { "nodes": nodes } })
}

fn person(p: &Person) -> Value {
    json!({ "login": p.login, "name": p.name })
}

/// A pull request's id: `PR_<owner>_<name>_<number>`.
fn node_id(owner: &str, name: &str, number: u64) -> String {
    format!("PR_{owner}_{name}_{number}")
}

fn pull_mut<'a>(s: &'a mut State, id: &str) -> Option<&'a mut PullData> {
    s.repos
        .iter_mut()
        .flat_map(|(o, n, pulls)| pulls.iter_mut().map(move |p| (o.clone(), n.clone(), p)))
        .find_map(|(o, n, p)| (node_id(&o, &n, p.number) == id).then_some(p))
}

fn summary(owner: &str, name: &str, p: &PullData) -> Value {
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

fn verdict_state(v: Verdict) -> &'static str {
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
    if p.merged {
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

/// When the pull request's head commit was made, if the world's remote has it.
fn committed(s: &State, owner: &str, name: &str, p: &PullData) -> Value {
    let bare = s.remotes.join("github.com").join(owner).join(format!("{name}.git"));
    gxm_core::git::run(&s.env, &bare, &["log", "-1", "--format=%cI", &p.head_sha])
        .ok()
        .and_then(|d| d.trim().parse::<jiff::Timestamp>().ok())
        .map_or(Value::Null, |t| json!(t.to_string()))
}

/// The id of `p`'s check rollup: that of its head commit, so a push makes it another one.
fn rollup_id(owner: &str, name: &str, p: &PullData) -> String {
    format!("SCR_{owner}_{name}_{}_{}", p.number, p.head_sha)
}

/// A page of `p`'s checks as `statusCheckRollup.contexts` answers it: `first` after position
/// `from`, the position after the last being the cursor.
fn contexts(s: &State, owner: &str, name: &str, p: &PullData, from: usize, first: usize) -> Value {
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

/// `p` in full, its checks' first page `checks` long.
fn pull(s: &State, owner: &str, name: &str, p: &PullData, checks: usize) -> Value {
    let mut v = summary(owner, name, p);
    let submitted: Vec<&ReviewData> = p.reviews.iter().filter(|r| r.verdict.is_some()).collect();
    // Each reviewer's standing is their latest review, except that a comment-only review
    // doesn't replace an approval or a request for changes, as on GitHub.
    let mut latest: Vec<&ReviewData> = Vec::new();
    for r in &submitted {
        let decided = |l: &&ReviewData| l.author == r.author && l.verdict != Some(Verdict::Comment);
        if r.verdict == Some(Verdict::Comment) && latest.iter().any(decided) {
            continue;
        }
        latest.retain(|l| l.author != r.author);
        latest.push(r);
    }
    let review_json = |r: &ReviewData| {
        json!({
            "author": person(&r.author),
            "state": r.verdict.map_or("PENDING", verdict_state),
            "body": r.body,
            "submittedAt": r.at.to_string(),
        })
    };
    let comment_json =
        |c: &CommentData| json!({ "author": person(&c.author), "body": c.body, "createdAt": c.at.to_string() });
    let threads: Vec<Value> = p
        .threads
        .iter()
        .filter(|t| t.comments.first().is_some_and(|c| public(p, c)))
        .map(|t| {
            let comments: Vec<Value> = t.comments.iter().filter(|c| public(p, c)).map(comment_json).collect();
            json!({ "id": t.id, "isResolved": t.resolved, "path": t.path, "line": t.line, "diffSide": t.side,
                    "comments": { "nodes": comments } })
        })
        .collect();
    v["id"] = json!(node_id(owner, name, p.number));
    v["body"] = json!(p.body);
    v["createdAt"] = json!(p.created.to_string());
    v["mergeable"] = json!(mergeable(s, owner, name, p));
    v["commits"] = json!({ "totalCount": p.commits });
    v["reviewRequests"] = json!({ "nodes": p.requested.iter().map(|r| json!({ "requestedReviewer": person(&r.person) })).collect::<Vec<_>>() });
    v["timelineItems"] = json!({ "nodes": p.requested.iter().map(|r| json!({ "createdAt": r.at.to_string(), "requestedReviewer": { "login": r.person.login } })).collect::<Vec<_>>() });
    v["latestReviews"] = json!({ "nodes": latest.into_iter().map(review_json).collect::<Vec<_>>() });
    v["reviews"] = json!({ "nodes": submitted.into_iter().map(review_json).collect::<Vec<_>>() });
    v["comments"] = json!({ "nodes": p.comments.iter().map(comment_json).collect::<Vec<_>>() });
    v["reviewThreads"] = json!({ "nodes": threads });
    // GitHub has no rollup for a commit nothing reported on.
    let rollup = (!p.checks.is_empty())
        .then(|| json!({ "id": rollup_id(owner, name, p), "contexts": contexts(s, owner, name, p, 0, checks) }));
    v["lastCommit"] = json!({ "nodes": [{ "commit": { "committedDate": committed(s, owner, name, p),
        "statusCheckRollup": rollup } }] });
    v
}

/// `addPullRequestReview`: a pending review by the viewer, with new threads on lines.
fn add_review(s: &mut State, vars: &Value) -> Value {
    let (viewer, now) = (s.viewer.clone(), s.now);
    let id = format!("PRR_{}", s.next_id);
    s.next_id += 1;
    let mut next = s.next_id;
    let Some(p) = pull_mut(s, vars["pullRequestId"].as_str().unwrap_or_default()) else {
        return error("Could not resolve to a PullRequest");
    };
    if vars["commitOID"].as_str() != Some(&p.head_sha) {
        return error("The review must be on the pull request's head commit");
    }
    let mut sent = Vec::new();
    for t in vars["threads"].as_array().cloned().unwrap_or_default() {
        let (path, body) = (t["path"].as_str().unwrap_or_default(), t["body"].as_str().unwrap_or_default());
        let line = t["line"].as_u64().and_then(|l| u32::try_from(l).ok()).unwrap_or(0);
        let side = if t["side"].as_str() == Some("LEFT") { "LEFT" } else { "RIGHT" };
        let comment = CommentData { author: viewer.clone(), body: body.to_owned(), at: now, review: Some(id.clone()) };
        p.threads.push(ThreadData {
            id: format!("PRRT_{next}"),
            path: path.to_owned(),
            line,
            side,
            resolved: false,
            comments: vec![comment],
        });
        next += 1;
        sent.push(SentComment { path: path.to_owned(), line: Some(line), body: body.to_owned(), thread: None });
    }
    p.reviews.push(ReviewData { id: id.clone(), author: viewer, verdict: None, body: String::new(), at: now, sent });
    s.next_id = next;
    json!({ "data": { "addPullRequestReview": { "pullRequestReview": { "id": id } } } })
}

/// `addPullRequestReviewThreadReply`: a reply, held in the pending review.
fn reply(s: &mut State, vars: &Value) -> Value {
    let (viewer, now) = (s.viewer.clone(), s.now);
    let (review, thread) =
        (vars["reviewId"].as_str().unwrap_or_default(), vars["threadId"].as_str().unwrap_or_default());
    let body = vars["body"].as_str().unwrap_or_default().to_owned();
    for (_, _, pulls) in &mut s.repos {
        for p in pulls {
            let Some(r) = p.reviews.iter().position(|r| r.id == review && r.verdict.is_none()) else { continue };
            let Some(t) = p.threads.iter_mut().find(|t| t.id == thread) else {
                return error("Could not resolve to a PullRequestReviewThread");
            };
            t.comments.push(CommentData {
                author: viewer,
                body: body.clone(),
                at: now,
                review: Some(review.to_owned()),
            });
            let path = t.path.clone();
            p.reviews[r].sent.push(SentComment { path, line: None, body, thread: Some(thread.to_owned()) });
            return json!({ "data": { "addPullRequestReviewThreadReply": { "comment": { "id": format!("C_{}", now.as_second()) } } } });
        }
    }
    error("Could not resolve to a pending PullRequestReview")
}

/// `submitPullRequestReview`: the pending review goes public with its verdict and body; the
/// viewer is no longer waited on.
fn submit(s: &mut State, vars: &Value) -> Value {
    let review = vars["reviewId"].as_str().unwrap_or_default();
    let verdict = match vars["event"].as_str() {
        Some("APPROVE") => Verdict::Approve,
        Some("REQUEST_CHANGES") => Verdict::RequestChanges,
        Some("COMMENT") => Verdict::Comment,
        _ => return error("Unknown PullRequestReviewEvent"),
    };
    for (_, _, pulls) in &mut s.repos {
        for p in pulls {
            let Some(r) = p.reviews.iter_mut().find(|r| r.id == review && r.verdict.is_none()) else { continue };
            r.verdict = Some(verdict);
            r.body = vars["body"].as_str().unwrap_or_default().to_owned();
            let who = r.author.login;
            p.requested.retain(|q| q.person.login != who);
            return json!({ "data": { "submitPullRequestReview": { "pullRequestReview": { "id": review, "state": verdict_state(verdict) } } } });
        }
    }
    error("Could not resolve to a pending PullRequestReview")
}

/// `mergePullRequest` with `SQUASH`: the branch's changes become one commit on the base, in the
/// world's bare repository, by real git, as GitHub does on its own copy.
fn merge(s: &mut State, vars: &Value) -> Value {
    let id = vars["pullRequestId"].as_str().unwrap_or_default().to_owned();
    let (remotes, env) = (s.remotes.clone(), s.env.clone());
    let Some((owner, name)) = s
        .repos
        .iter()
        .find_map(|(o, n, pulls)| pulls.iter().any(|p| node_id(o, n, p.number) == id).then(|| (o.clone(), n.clone())))
    else {
        return error("Could not resolve to a PullRequest");
    };
    let Some(p) = pull_mut(s, &id) else { return error("Could not resolve to a PullRequest") };
    if p.merged {
        return error("Pull request is already merged");
    }
    if vars["expectedHeadOid"].as_str() != Some(&p.head_sha) {
        return error("Head branch was modified. Review and try the merge again.");
    }
    if !p.checks.iter().all(|c| c.passed && !c.queued) {
        return error("Required status checks have not passed");
    }
    let bare = remotes.join("github.com").join(&owner).join(format!("{name}.git"));
    let git = |args: &[&str]| gxm_core::git::run(&env, &bare, args).map(|o| o.trim().to_owned());
    let headline = vars["commitHeadline"].as_str().unwrap_or(&p.title).to_owned();
    let made = (|| {
        let base = git(&["rev-parse", &format!("refs/heads/{}", p.base_ref)])?;
        let tree = git(&["merge-tree", "--write-tree", &base, &p.head_sha])?;
        let tree = tree.lines().next().unwrap_or_default().to_owned();
        let commit = git(&["commit-tree", &tree, "-p", &base, "-m", &headline])?;
        git(&["update-ref", &format!("refs/heads/{}", p.base_ref), &commit, &base])?;
        Ok::<_, gxm_core::git::GitError>(commit)
    })();
    match made {
        Ok(commit) => {
            p.merged = true;
            p.merge_commit = Some(commit);
            let head = format!("refs/heads/{}", p.head_ref);
            // A repository set to delete merged branches deletes this one, as GitHub does.
            if s.settings_mut(&owner, &name).is_some_and(|st| st.delete_branch_on_merge) {
                git(&["update-ref", "-d", &head]).ok();
            }
            json!({ "data": { "mergePullRequest": { "pullRequest": { "state": "MERGED" } } } })
        }
        Err(e) => error(&format!("Merge conflict: {e}")),
    }
}
