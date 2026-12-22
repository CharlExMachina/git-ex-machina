//! Reading GitHub's answers. They come off the network, so nothing here trusts their shape: a
//! field that isn't what it should be is missing, or an error that says what is.

use std::collections::HashSet;

use jiff::Timestamp;
use serde_json::Value;

use super::super::ForgeError;
use super::super::model::{
    AskedTeam, Check, CheckState, Comment, Decision, Event, HeadRepository, JobId, MergeState, Mergeable, Pull,
    PullState, PullSummary, ReviewStatus, Reviewer, Side, Thread, User, Verdict,
};

pub(super) fn bad(what: &str) -> ForgeError {
    ForgeError::Parse(format!("no {what}"))
}

/// A walk through one connection's pages that GitHub's answers can't send round in circles:
/// each page has to bring something and point past every page before it.
#[derive(Default)]
pub(super) struct Pages(HashSet<String>);

impl Pages {
    /// Where the page after `page` starts, or None when `page` is the last.
    pub(super) fn after(&mut self, page: &Value) -> Result<Option<String>, ForgeError> {
        match page["pageInfo"]["hasNextPage"].as_bool() {
            Some(false) => return Ok(None),
            Some(true) => {}
            None => return Err(bad("page information")),
        }
        let cursor = text(&page["pageInfo"]["endCursor"])?;
        let empty = page["nodes"].as_array().is_none_or(Vec::is_empty);
        if empty || cursor.is_empty() || !self.0.insert(cursor.clone()) {
            return Err(bad("next page cursor"));
        }
        Ok(Some(cursor))
    }
}

/// A connection's nodes, without the ones GitHub blanks out, or an error when it isn't one: a
/// missing list isn't an empty one.
pub(super) fn nodes(v: &Value) -> Result<Vec<Value>, ForgeError> {
    let nodes = v["nodes"].as_array().ok_or_else(|| bad("list"))?;
    Ok(nodes.iter().filter(|n| !n.is_null()).cloned().collect())
}

/// What's at `path` in `v`, taken out of it; null when it isn't there, whatever is instead.
pub(super) fn take(mut v: Value, path: &[&str]) -> Value {
    for key in path {
        v = v.get_mut(key).map(Value::take).unwrap_or_default();
    }
    v
}

pub(super) fn text(v: &Value) -> Result<String, ForgeError> {
    v.as_str().map(str::to_owned).ok_or_else(|| bad("text"))
}

/// A database id, exactly as GitHub wrote it, however many digits: None for null, zero, or
/// anything else that names no row.
fn id(v: &Value) -> Option<String> {
    v.as_u64().filter(|&n| n > 0).map(|n| n.to_string())
}

fn time(v: &Value) -> Result<Timestamp, ForgeError> {
    v.as_str().and_then(|s| s.parse().ok()).ok_or_else(|| bad("time"))
}

/// A user, or GitHub's stand-in for a deleted account.
pub(super) fn user(v: &Value) -> Result<User, ForgeError> {
    if v.is_null() {
        return Ok(User { login: "ghost".to_owned(), name: "Deleted user".to_owned() });
    }
    let login = text(&v["login"])?;
    let name = v["name"].as_str().filter(|n| !n.is_empty()).unwrap_or(&login).to_owned();
    Ok(User { login, name })
}

pub(super) fn summary(v: &Value) -> Result<PullSummary, ForgeError> {
    let state = match (v["state"].as_str(), v["isDraft"].as_bool()) {
        (Some("MERGED"), _) => PullState::Merged,
        (Some("CLOSED"), _) => PullState::Closed,
        (Some("OPEN"), Some(true)) => PullState::Draft,
        (Some("OPEN"), _) => PullState::Open,
        _ => return Err(bad("state")),
    };
    Ok(PullSummary {
        number: v["number"].as_u64().ok_or_else(|| bad("number"))?,
        title: text(&v["title"])?,
        state,
        author: user(&v["author"])?,
        head_repo: match (v["isCrossRepository"].as_bool(), v["headRepository"]["nameWithOwner"].as_str()) {
            (Some(false), Some(_)) => HeadRepository::Here,
            (Some(true), Some(name)) => HeadRepository::Fork(name.to_owned()),
            _ => HeadRepository::Unavailable,
        },
        head_ref: text(&v["headRefName"])?,
        head_sha: text(&v["headRefOid"])?,
        base_ref: text(&v["baseRefName"])?,
        merge_commit: v["mergeCommit"]["oid"].as_str().map(str::to_owned),
        url: text(&v["url"])?,
    })
}

fn status(state: &str) -> Option<ReviewStatus> {
    Some(match state {
        "APPROVED" => ReviewStatus::Approved,
        "CHANGES_REQUESTED" => ReviewStatus::ChangesRequested,
        "COMMENTED" => ReviewStatus::Commented,
        // Pending reviews are drafts; dismissed ones no longer count.
        _ => return None,
    })
}

/// `v` in full, with its checks and threads as far as they could be read.
pub(super) fn pull(
    v: &Value,
    checks: Result<Vec<Check>, ForgeError>,
    threads: Result<Vec<Thread>, ForgeError>,
) -> Result<Pull, ForgeError> {
    let (checks, checks_error) = match checks {
        Ok(checks) => (checks, None),
        Err(error) => (Vec::new(), Some(error.to_string())),
    };
    let (threads, threads_error) = match threads {
        Ok(threads) => (threads, None),
        // The ones that came with the pull request still count.
        Err(error) => (self::threads(&nodes(&v["reviewThreads"])?)?, Some(error.to_string())),
    };
    let (reviewers, teams) = review(v)?;
    let mut conversation = Vec::new();
    for r in nodes(&v["reviews"])? {
        let Some(status) = r["state"].as_str().and_then(status) else { continue };
        let body = r["body"].as_str().unwrap_or_default().to_owned();
        conversation.push(Event::Review {
            author: user(&r["author"])?,
            status,
            body,
            at: time(&r["submittedAt"])?,
            commit: r["commit"]["oid"].as_str().map(str::to_owned),
        });
    }
    for c in nodes(&v["comments"])? {
        conversation.push(Event::Comment(comment(&c)?));
    }
    conversation.sort_by_key(Event::at);
    Ok(Pull {
        summary: summary(v)?,
        id: text(&v["id"])?,
        body: v["body"].as_str().unwrap_or_default().to_owned(),
        created: time(&v["createdAt"])?,
        commits: v["commits"]["totalCount"].as_u64().and_then(|n| u32::try_from(n).ok()).unwrap_or(0),
        mergeable: match (v["mergeable"].as_str(), v["mergeStateStatus"].as_str()) {
            (Some("CONFLICTING"), _) | (_, Some("DIRTY")) => Mergeable::Conflicts,
            (Some("MERGEABLE"), _) => Mergeable::Clean,
            _ => Mergeable::Unknown,
        },
        decision: match v["reviewDecision"].as_str() {
            Some("APPROVED") => Some(Decision::Approved),
            Some("CHANGES_REQUESTED") => Some(Decision::ChangesRequested),
            // Anything GitHub adds later isn't an approval until we know what it means.
            Some(_) => Some(Decision::ReviewRequired),
            None => None,
        },
        merge_state: match v["mergeStateStatus"].as_str() {
            Some("CLEAN" | "HAS_HOOKS") => MergeState::Ready,
            Some("UNSTABLE") => MergeState::Unstable,
            Some("BEHIND") => MergeState::Behind,
            Some("BLOCKED" | "DIRTY" | "DRAFT") => MergeState::Blocked,
            _ => MergeState::Unknown,
        },
        reviewers,
        teams,
        checks,
        checks_error,
        threads,
        threads_error,
        conversation,
    })
}

/// Who reviewed `v`, with the verdict of theirs that stands, and who is asked to: people, then
/// teams.
fn review(v: &Value) -> Result<(Vec<Reviewer>, Vec<AskedTeam>), ForgeError> {
    let author = user(&v["author"])?.login;
    // Each reviewer, and when they gave the newest review of theirs we've seen.
    let mut found: Vec<(Reviewer, Option<Timestamp>)> = Vec::new();
    let latest = nodes(&v["latestReviews"])?;
    let opinions = nodes(&v["latestOpinionatedReviews"])?;
    for r in latest.iter().chain(&opinions).chain([&v["viewerLatestReview"]]) {
        let Some(status) = r["state"].as_str().and_then(status) else { continue };
        let who = user(&r["author"])?;
        // The author answering a thread files a review too; they aren't their own reviewer.
        if who.login == author {
            continue;
        }
        let commit = r["commit"]["oid"].as_str().map(str::to_owned);
        let at = time(&r["submittedAt"]).ok();
        match found.iter_mut().find(|(known, _)| known.user.login == who.login) {
            Some((known, newest)) if at > *newest => {
                (known.status, known.reviewed_commit, *newest) = (status, commit, at);
            }
            Some(_) => {}
            None => {
                let new = Reviewer { user: who, status, verdict: None, requested_at: None, reviewed_commit: commit };
                found.push((new, at));
            }
        }
    }
    let mut reviewers: Vec<Reviewer> = found.into_iter().map(|(r, _)| r).collect();
    // A verdict stands until its author gives another or someone dismisses it. A comment since, or
    // being asked again, doesn't change it.
    for r in &opinions {
        let (status, verdict) = match r["state"].as_str() {
            Some("APPROVED") => (ReviewStatus::Approved, Verdict::Approve),
            Some("CHANGES_REQUESTED") => (ReviewStatus::ChangesRequested, Verdict::RequestChanges),
            _ => continue,
        };
        let who = user(&r["author"])?.login;
        if let Some(known) = reviewers.iter_mut().find(|known| known.user.login == who) {
            (known.status, known.verdict) = (status, Some(verdict));
        }
    }
    // When each was last asked: the newest request event naming them.
    let asked = nodes(&v["timelineItems"])?;
    let asked_at = |field: &str, name: &str| {
        asked
            .iter()
            .filter(|e| e["requestedReviewer"][field].as_str() == Some(name))
            .filter_map(|e| time(&e["createdAt"]).ok())
            .max()
    };
    let mut teams = Vec::new();
    for r in nodes(&v["reviewRequests"])? {
        let who = &r["requestedReviewer"];
        if !who["login"].is_string() {
            // A team, by name when the token may read it.
            let name = who["name"].as_str().map(str::to_owned);
            let requested_at = name.as_deref().and_then(|n| asked_at("name", n));
            teams.push(AskedTeam { name, requested_at });
            continue;
        }
        let user = user(who)?;
        let requested_at = asked_at("login", &user.login);
        match reviewers.iter_mut().find(|r| r.user.login == user.login) {
            Some(known) => (known.status, known.requested_at) = (ReviewStatus::Requested, requested_at),
            None => reviewers.push(Reviewer {
                user,
                status: ReviewStatus::Requested,
                verdict: None,
                requested_at,
                reviewed_commit: None,
            }),
        }
    }
    Ok((reviewers, teams))
}

pub(super) fn threads(nodes: &[Value]) -> Result<Vec<Thread>, ForgeError> {
    let thread = |t: &Value| {
        Ok(Thread {
            id: text(&t["id"])?,
            path: text(&t["path"])?,
            line: t["line"].as_u64().and_then(|l| u32::try_from(l).ok()),
            side: if t["diffSide"].as_str() == Some("LEFT") { Side::Old } else { Side::New },
            resolved: t["isResolved"].as_bool().unwrap_or(false),
            comments: self::nodes(&t["comments"])?.iter().map(comment).collect::<Result<_, _>>()?,
        })
    };
    nodes.iter().map(thread).collect()
}

fn comment(v: &Value) -> Result<Comment, ForgeError> {
    Ok(Comment { author: user(&v["author"])?, body: text(&v["body"])?, at: time(&v["createdAt"])? })
}

/// A check run (GitHub Actions and apps) or a commit status (older integrations).
pub(super) fn check(v: &Value) -> Check {
    if v["__typename"].as_str() == Some("StatusContext") {
        let state = match v["state"].as_str() {
            Some("SUCCESS") => CheckState::Passed,
            Some("FAILURE" | "ERROR") => CheckState::Failed,
            _ => CheckState::Pending,
        };
        let name = v["context"].as_str().unwrap_or("status").to_owned();
        let title = v["description"].as_str().unwrap_or_default().to_owned();
        return Check { name, state, title, seconds: None, job: None, run: None, workflow: None, event: None };
    }
    let state = match (v["status"].as_str(), v["conclusion"].as_str()) {
        (Some("COMPLETED"), Some("SUCCESS" | "NEUTRAL")) => CheckState::Passed,
        (Some("COMPLETED"), Some("SKIPPED")) => CheckState::Skipped,
        (Some("COMPLETED"), _) => CheckState::Failed,
        _ => CheckState::Pending,
    };
    let seconds = match (time(&v["startedAt"]), time(&v["completedAt"])) {
        (Ok(a), Ok(b)) => u32::try_from(b.as_second() - a.as_second()).ok(),
        _ => None,
    };
    // Only a GitHub Actions job runs again through Actions. Another app's check run has an id too,
    // but no workflow run, and its id names no job.
    let run = &v["checkSuite"]["workflowRun"];
    let actions = run.is_object();
    Check {
        name: v["name"].as_str().unwrap_or("check").to_owned(),
        state,
        title: v["title"].as_str().unwrap_or_default().to_owned(),
        seconds,
        job: id(&v["databaseId"]).filter(|_| actions).map(JobId),
        run: id(&run["databaseId"]),
        workflow: run["workflow"]["name"].as_str().map(str::to_owned),
        event: run["event"].as_str().map(str::to_owned),
    }
}
