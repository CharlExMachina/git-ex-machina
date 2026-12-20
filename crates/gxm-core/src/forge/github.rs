//! GitHub, through its GraphQL API: one request per question, and a review sent as one
//! pending review that collects every comment and reply, then is submitted.

use std::collections::{HashMap, HashSet};

use jiff::Timestamp;
use serde_json::{Value, json};

use super::model::{
    Check, CheckState, Comment, Event, HeadRepository, Mergeable, Pull, PullState, PullSummary, ReviewStatus, Reviewer,
    Side, Submission, Thread, User, Verdict,
};
use super::{Forge, ForgeError, http};
use crate::remote::Provider;

pub struct GitHub {
    endpoint: String,
    /// The REST API's root: the same host's, under `/v3` on GitHub Enterprise.
    rest: String,
    token: String,
    owner: String,
    name: String,
}

impl GitHub {
    pub fn new(api: &str, token: String, owner: String, name: String) -> GitHub {
        let api = api.trim_end_matches('/');
        let rest = if api.ends_with("/api") { format!("{api}/v3") } else { api.to_owned() };
        GitHub { endpoint: format!("{api}/graphql"), rest, token, owner, name }
    }

    /// A REST call on this repository: `method` on `/repos/owner/name` + `path`.
    fn repo_rest(&self, method: &str, path: &str) -> Result<Value, ForgeError> {
        let url = format!("{}/repos/{}/{}{path}", self.rest, self.owner, self.name);
        http::rest(method, &url, &self.token, None)
    }

    /// Runs one operation; GraphQL reports failures in `errors`, beside or instead of `data`.
    fn run(&self, operation: &str, query: &str, variables: &Value) -> Result<Value, ForgeError> {
        let body = json!({ "operationName": operation, "query": query, "variables": variables });
        let mut answer = http::post_json(&self.endpoint, &self.token, &body)?;
        if let Some(e) = answer.get("errors").and_then(Value::as_array).and_then(|e| e.first()) {
            return Err(ForgeError::Api(e["message"].as_str().unwrap_or("GitHub refused the request").to_owned()));
        }
        Ok(answer["data"].take())
    }

    fn repo_vars(&self) -> Value {
        json!({ "owner": self.owner, "name": self.name })
    }

    /// The repository's answer to `field` for each of `items`, asked in as few requests as
    /// GitHub takes: `field` once per item, aliased `a0`, `a1`, …, with the item, of GraphQL type
    /// `ty`, in place of `$it`.
    fn ask_each(&self, operation: &str, ty: &str, field: &str, items: &[&str]) -> Result<Vec<Value>, ForgeError> {
        let mut out = Vec::new();
        for chunk in items.chunks(ASKS_PER_QUERY) {
            let declared: String = (0..chunk.len()).map(|i| format!(", $a{i}: {ty}")).collect();
            let asked: String =
                (0..chunk.len()).map(|i| format!("    a{i}: {}\n", field.replace("$it", &format!("$a{i}")))).collect();
            let query = format!(
                "query {operation}($owner: String!, $name: String!{declared}) {{\n  repository(owner: $owner, name: $name) {{\n{asked}  }}\n}}"
            );
            let mut vars = self.repo_vars();
            for (i, item) in chunk.iter().enumerate() {
                vars[format!("a{i}").as_str()] = json!(item);
            }
            let mut data = self.run(operation, &query, &vars)?;
            out.extend((0..chunk.len()).map(|i| data["repository"][format!("a{i}").as_str()].take()));
        }
        Ok(out)
    }
}

/// How many items [`GitHub::ask_each`] asks about in one request, which keeps it far under
/// GitHub's limits however many worktrees or commits there are.
const ASKS_PER_QUERY: usize = 50;

const SUMMARY: &str = "fragment summary on PullRequest {
  number title state isDraft url headRefName headRefOid baseRefName
  isCrossRepository headRepository { nameWithOwner }
  mergeCommit { oid }
  author { login ... on User { name } }
}";

/// A pull request in full: its review, threads, conversation and the first page of the checks
/// on its newest commit ([`CHECK_PAGE`] reads the rest), with the ids that let a failed check run
/// again.
const FULL: &str = "fragment full on PullRequest {
  ...summary
  id body createdAt mergeable
  commits { totalCount }
  reviewRequests(first: 20) { nodes { requestedReviewer { ... on User { login name } } } }
  timelineItems(itemTypes: [REVIEW_REQUESTED_EVENT], last: 50) { nodes {
    ... on ReviewRequestedEvent { createdAt requestedReviewer { ... on User { login } } } } }
  latestReviews(first: 20) { nodes { author { login ... on User { name } } state submittedAt } }
  reviews(first: 100) { nodes { author { login ... on User { name } } state body submittedAt commit { oid } } }
  comments(first: 100) { nodes { author { login ... on User { name } } body createdAt } }
  reviewThreads(first: 100) { nodes { id isResolved path line diffSide
    comments(first: 100) { nodes { author { login ... on User { name } } body createdAt } } } }
  lastCommit: commits(last: 1) { nodes { commit { statusCheckRollup { id contexts(first: 100) { nodes {
    __typename
    ... on CheckRun { name status conclusion title startedAt completedAt databaseId
      checkSuite { workflowRun { databaseId event workflow { name } } } }
    ... on StatusContext { context state description }
  } pageInfo { hasNextPage endCursor } } } } } }
}";

/// The checks after `$after` in the rollup `$id`, with the same fields as [`FULL`]'s first page.
/// Asked of the rollup, not of the pull request, they come from the same commit even when its
/// branch moves on between pages.
const CHECK_PAGE: &str = "query CheckPage($id: ID!, $after: String!) {
  node(id: $id) { ... on StatusCheckRollup { contexts(first: 100, after: $after) { nodes {
    __typename
    ... on CheckRun { name status conclusion title startedAt completedAt databaseId
      checkSuite { workflowRun { databaseId event workflow { name } } } }
    ... on StatusContext { context state description }
  } pageInfo { hasNextPage endCursor } } } }
}";

impl Forge for GitHub {
    fn provider(&self) -> Provider {
        Provider::GitHub
    }

    fn viewer(&self) -> Result<User, ForgeError> {
        let data = self.run("Viewer", "query Viewer { viewer { login name } }", &json!({}))?;
        user(&data["viewer"])
    }

    fn pulls(&self) -> Result<Vec<PullSummary>, ForgeError> {
        let query = format!(
            "query Pulls($owner: String!, $name: String!) {{
  repository(owner: $owner, name: $name) {{
    open: pullRequests(states: [OPEN], first: 50, orderBy: {{field: UPDATED_AT, direction: DESC}}) {{ nodes {{ ...summary }} }}
    merged: pullRequests(states: [MERGED], first: 30, orderBy: {{field: UPDATED_AT, direction: DESC}}) {{ nodes {{ ...summary }} }}
  }}
}}
{SUMMARY}"
        );
        let data = self.run("Pulls", &query, &self.repo_vars())?;
        let repo = &data["repository"];
        nodes(&repo["open"]).iter().chain(nodes(&repo["merged"]).iter()).map(summary).collect()
    }

    fn pull(&self, number: u64) -> Result<Pull, ForgeError> {
        let query = format!(
            "query Pull($owner: String!, $name: String!, $number: Int!) {{
  repository(owner: $owner, name: $name) {{
    pullRequest(number: $number) {{ ...full }}
  }}
}}
{FULL}
{SUMMARY}"
        );
        let mut vars = self.repo_vars();
        vars["number"] = json!(number);
        let data = self.run("Pull", &query, &vars)?;
        let pr = &data["repository"]["pullRequest"];
        if pr.is_null() {
            return Err(ForgeError::Api(format!("there's no pull request #{number}")));
        }
        pull(pr, Ok(self.checks(pr)?))
    }

    fn open_pulls(&self) -> Result<Vec<Pull>, ForgeError> {
        let query = format!(
            "query OpenPulls($owner: String!, $name: String!, $first: Int!, $after: String) {{
  repository(owner: $owner, name: $name) {{
    pullRequests(states: [OPEN], first: $first, after: $after, orderBy: {{field: CREATED_AT, direction: ASC}}) {{
      nodes {{ ...full }}
      pageInfo {{ hasNextPage endCursor }}
    }}
  }}
}}
{FULL}
{SUMMARY}"
        );
        let mut vars = self.repo_vars();
        // Thirty in full keeps each page under GitHub's limit of 500,000 nodes a query.
        vars["first"] = json!(30);
        let mut out = Vec::new();
        let mut pages = Pages::default();
        loop {
            let data = self.run("OpenPulls", &query, &vars)?;
            let page = &data["repository"]["pullRequests"];
            for p in nodes(page) {
                out.push(pull(&p, self.checks(&p))?);
            }
            let Some(after) = pages.after(page)? else { return Ok(out) };
            vars["after"] = json!(after);
        }
    }

    fn proposed(&self, branches: &[&str]) -> Result<Vec<String>, ForgeError> {
        let field = "pullRequests(headRefName: $it, states: [OPEN, CLOSED, MERGED], first: 20) {
            nodes { isCrossRepository } pageInfo { hasNextPage endCursor }
        }";
        let answers = self.ask_each("Proposed", "String!", field, branches)?;
        let mut proposed = Vec::new();
        for (&branch, mut page) in branches.iter().zip(answers) {
            let mut vars = self.repo_vars();
            vars["branch"] = json!(branch);
            let mut pages = Pages::default();
            loop {
                if nodes(&page).iter().any(|p| p["isCrossRepository"] == false) {
                    proposed.push(branch.to_owned());
                    break;
                }
                let Some(after) = pages.after(&page)? else { break };
                vars["after"] = json!(after);
                let query = "query ProposedPage($owner: String!, $name: String!, $branch: String!, $after: String!) {
                    repository(owner: $owner, name: $name) {
                        pullRequests(headRefName: $branch, states: [OPEN, CLOSED, MERGED], first: 20, after: $after) {
                            nodes { isCrossRepository } pageInfo { hasNextPage endCursor }
                        }
                    }
                }";
                page = self.run("ProposedPage", query, &vars)?["repository"]["pullRequests"].take();
            }
        }
        Ok(proposed)
    }

    fn landed_by(&self, commits: &[&str]) -> Result<HashMap<String, u64>, ForgeError> {
        let field = "object(oid: $it) { ... on Commit {
      associatedPullRequests(first: 10) { nodes { number state mergeCommit { oid } } } } }";
        let answers = self.ask_each("LandedBy", "GitObjectID!", field, commits)?;
        let mut out = HashMap::new();
        for (commit, a) in commits.iter().zip(answers) {
            // A commit not on the default branch also lists the open pull requests that hold it.
            let merged: Vec<Value> =
                nodes(&a["associatedPullRequests"]).into_iter().filter(|p| p["state"] == "MERGED").collect();
            let made = merged.iter().find(|p| p["mergeCommit"]["oid"] == *commit).or(merged.first());
            if let Some(n) = made.and_then(|p| p["number"].as_u64()) {
                out.insert((*commit).to_owned(), n);
            }
        }
        Ok(out)
    }

    fn rerun_check(&self, check: &Check) -> Result<(), ForgeError> {
        let job = check
            .job
            .as_deref()
            .ok_or_else(|| ForgeError::Api(format!("{} can't be run again from here", check.name)))?;
        self.repo_rest("POST", &format!("/actions/jobs/{job}/rerun"))?;
        Ok(())
    }

    fn rerun_failed(&self, pull: &Pull) -> Result<(), ForgeError> {
        // Ask each run once. GitHub refuses a second ask, as the run's failed jobs are queued by then.
        let mut asked = std::collections::HashSet::new();
        let runs: Vec<&str> = pull.failing().filter_map(|c| c.run.as_deref()).filter(|r| asked.insert(*r)).collect();
        if runs.is_empty() {
            return Err(ForgeError::Api("none of its failed checks can be run again from here".to_owned()));
        }
        let mut refused = Vec::new();
        for run in &runs {
            if let Err(error) = self.repo_rest("POST", &format!("/actions/runs/{run}/rerun-failed-jobs")) {
                refused.push(format!("run {run} ({error})"));
            }
        }
        if refused.is_empty() {
            return Ok(());
        }
        Err(ForgeError::Api(format!(
            "Queued {} of {} workflow runs. Couldn't re-run {}",
            runs.len() - refused.len(),
            runs.len(),
            refused.join(", ")
        )))
    }

    fn squash_merge(&self, pull: &Pull, headline: &str) -> Result<(), ForgeError> {
        self.merge(pull, headline)
    }

    fn submit(&self, pull: &Pull, review: &Submission) -> Result<(), ForgeError> {
        let threads: Vec<Value> = review
            .comments
            .iter()
            .map(|c| json!({ "path": c.path, "line": c.line, "side": side_name(c.side), "body": c.body }))
            .collect();
        let added = self.run(
            "AddReview",
            "mutation AddReview($pullRequestId: ID!, $commitOID: GitObjectID!, $threads: [DraftPullRequestReviewThread]) {
  addPullRequestReview(input: {pullRequestId: $pullRequestId, commitOID: $commitOID, threads: $threads}) { pullRequestReview { id } }
}",
            &json!({ "pullRequestId": pull.id, "commitOID": pull.summary.head_sha, "threads": threads }),
        )?;
        let review_id = text(&added["addPullRequestReview"]["pullRequestReview"]["id"])?;
        for reply in &review.replies {
            self.run(
                "ReplyToThread",
                "mutation ReplyToThread($reviewId: ID!, $threadId: ID!, $body: String!) {
  addPullRequestReviewThreadReply(input: {pullRequestReviewId: $reviewId, pullRequestReviewThreadId: $threadId, body: $body}) { comment { id } }
}",
                &json!({ "reviewId": review_id, "threadId": reply.thread, "body": reply.body }),
            )?;
        }
        let event = match review.verdict {
            Verdict::Comment => "COMMENT",
            Verdict::Approve => "APPROVE",
            Verdict::RequestChanges => "REQUEST_CHANGES",
        };
        self.run(
            "SubmitReview",
            "mutation SubmitReview($reviewId: ID!, $event: PullRequestReviewEvent!, $body: String) {
  submitPullRequestReview(input: {pullRequestReviewId: $reviewId, event: $event, body: $body}) { pullRequestReview { id state } }
}",
            &json!({ "reviewId": review_id, "event": event, "body": review.body }),
        )?;
        Ok(())
    }
}

impl GitHub {
    /// Every check on `pr`'s newest commit. The first page came with it; the rest are asked of
    /// that commit's rollup by its id, so a push between pages can't mix two commits' checks.
    fn checks(&self, pr: &Value) -> Result<Vec<Check>, ForgeError> {
        let rollup = &pr["lastCommit"]["nodes"][0]["commit"]["statusCheckRollup"];
        if rollup.is_null() {
            return Ok(Vec::new());
        }
        let first = &rollup["contexts"];
        let nodes = first["nodes"].as_array().ok_or_else(|| bad("page of checks"))?;
        let mut out: Vec<Check> = nodes.iter().map(check).collect();
        let mut pages = Pages::default();
        let mut after = pages.after(first)?;
        while let Some(cursor) = after {
            let vars = json!({ "id": text(&rollup["id"])?, "after": cursor });
            let page = self.run("CheckPage", CHECK_PAGE, &vars)?["node"]["contexts"].take();
            let Some(more) = page["nodes"].as_array() else { return Err(bad("page of checks")) };
            out.extend(more.iter().map(check));
            after = pages.after(&page)?;
        }
        Ok(out)
    }

    pub(super) fn merge(&self, pull: &Pull, headline: &str) -> Result<(), ForgeError> {
        if pull.checks_error.is_some() {
            return Err(ForgeError::Api("Refresh the checks before merging".to_owned()));
        }
        self.run(
            "MergePull",
            "mutation MergePull($pullRequestId: ID!, $expectedHeadOid: GitObjectID!, $commitHeadline: String) {
  mergePullRequest(input: {pullRequestId: $pullRequestId, mergeMethod: SQUASH, expectedHeadOid: $expectedHeadOid, commitHeadline: $commitHeadline}) { pullRequest { state } }
}",
            &json!({ "pullRequestId": pull.id, "expectedHeadOid": pull.summary.head_sha, "commitHeadline": headline }),
        )?;
        Ok(())
    }
}

fn side_name(side: Side) -> &'static str {
    match side {
        Side::Old => "LEFT",
        Side::New => "RIGHT",
    }
}

fn bad(what: &str) -> ForgeError {
    ForgeError::Parse(format!("no {what}"))
}

/// A walk through one connection's pages that GitHub's answers can't send round in circles:
/// each page has to bring something and point past every page before it.
#[derive(Default)]
struct Pages(HashSet<String>);

impl Pages {
    /// Where the page after `page` starts, or None when `page` is the last.
    fn after(&mut self, page: &Value) -> Result<Option<String>, ForgeError> {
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

fn nodes(v: &Value) -> Vec<Value> {
    v["nodes"].as_array().cloned().unwrap_or_default()
}

fn text(v: &Value) -> Result<String, ForgeError> {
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
fn user(v: &Value) -> Result<User, ForgeError> {
    if v.is_null() {
        return Ok(User { login: "ghost".to_owned(), name: "Deleted user".to_owned() });
    }
    let login = text(&v["login"])?;
    let name = v["name"].as_str().filter(|n| !n.is_empty()).unwrap_or(&login).to_owned();
    Ok(User { login, name })
}

fn summary(v: &Value) -> Result<PullSummary, ForgeError> {
    let state = match (v["state"].as_str(), v["isDraft"].as_bool()) {
        (Some("MERGED"), _) => PullState::Merged,
        (Some("CLOSED"), _) => PullState::Closed,
        (_, Some(true)) => PullState::Draft,
        _ => PullState::Open,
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

fn pull(v: &Value, checks: Result<Vec<Check>, ForgeError>) -> Result<Pull, ForgeError> {
    let (checks, checks_error) = match checks {
        Ok(checks) => (checks, None),
        Err(error) => (Vec::new(), Some(error.to_string())),
    };
    let author = user(&v["author"])?;
    let mut reviewers = Vec::new();
    for r in nodes(&v["latestReviews"]) {
        // The author answering a thread files a review too; they aren't their own reviewer.
        if let Some(status) = r["state"].as_str().and_then(status)
            && let who = user(&r["author"])?
            && who.login != author.login
        {
            reviewers.push(Reviewer { user: who, status, requested_at: None });
        }
    }
    // When each person was last asked: the newest request event naming them.
    let asked = nodes(&v["timelineItems"]);
    let asked_at = |login: &str| {
        asked
            .iter()
            .filter(|e| e["requestedReviewer"]["login"].as_str() == Some(login))
            .filter_map(|e| time(&e["createdAt"]).ok())
            .max()
    };
    for r in nodes(&v["reviewRequests"]) {
        let who = &r["requestedReviewer"];
        // Teams have no login here; they're left out until teams are designed.
        if who["login"].is_string() {
            let u = user(who)?;
            let requested_at = asked_at(&u.login);
            // Asked again after reviewing: they're asked, and their earlier review stays in the
            // conversation.
            reviewers.retain(|r| r.user.login != u.login);
            reviewers.push(Reviewer { user: u, status: ReviewStatus::Requested, requested_at });
        }
    }
    let mut conversation = Vec::new();
    for r in nodes(&v["reviews"]) {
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
    for c in nodes(&v["comments"]) {
        conversation.push(Event::Comment(comment(&c)?));
    }
    conversation.sort_by_key(Event::at);
    let threads = nodes(&v["reviewThreads"])
        .iter()
        .map(|t| {
            Ok(Thread {
                id: text(&t["id"])?,
                path: text(&t["path"])?,
                line: t["line"].as_u64().and_then(|l| u32::try_from(l).ok()),
                side: if t["diffSide"].as_str() == Some("LEFT") { Side::Old } else { Side::New },
                resolved: t["isResolved"].as_bool().unwrap_or(false),
                comments: nodes(&t["comments"]).iter().map(comment).collect::<Result<_, _>>()?,
            })
        })
        .collect::<Result<Vec<_>, ForgeError>>()?;
    Ok(Pull {
        summary: summary(v)?,
        id: text(&v["id"])?,
        body: v["body"].as_str().unwrap_or_default().to_owned(),
        created: time(&v["createdAt"])?,
        commits: v["commits"]["totalCount"].as_u64().and_then(|n| u32::try_from(n).ok()).unwrap_or(0),
        mergeable: match v["mergeable"].as_str() {
            Some("MERGEABLE") => Mergeable::Clean,
            Some("CONFLICTING") => Mergeable::Conflicts,
            _ => Mergeable::Unknown,
        },
        reviewers,
        checks,
        checks_error,
        threads,
        conversation,
    })
}

fn comment(v: &Value) -> Result<Comment, ForgeError> {
    Ok(Comment { author: user(&v["author"])?, body: text(&v["body"])?, at: time(&v["createdAt"])? })
}

/// A check run (GitHub Actions and apps) or a commit status (older integrations).
fn check(v: &Value) -> Check {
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
        job: id(&v["databaseId"]).filter(|_| actions),
        run: id(&run["databaseId"]),
        workflow: run["workflow"]["name"].as_str().map(str::to_owned),
        event: run["event"].as_str().map(str::to_owned),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(more: bool, cursor: Option<&str>, nodes: usize) -> Value {
        json!({ "nodes": vec![json!({}); nodes], "pageInfo": { "hasNextPage": more, "endCursor": cursor } })
    }

    #[test]
    fn pages_end_on_the_last_and_refuse_to_go_round_in_circles() {
        let mut pages = Pages::default();
        assert_eq!(pages.after(&page(true, Some("a"), 1)), Ok(Some("a".to_owned())));
        assert_eq!(pages.after(&page(true, Some("b"), 1)), Ok(Some("b".to_owned())));
        assert!(matches!(pages.after(&page(true, Some("a"), 1)), Err(ForgeError::Parse(_))), "back to a page");
        assert_eq!(Pages::default().after(&page(false, None, 1)), Ok(None));
        assert!(Pages::default().after(&Value::Null).is_err(), "a missing page cannot end a list");
        for broken in [page(true, None, 1), page(true, Some(""), 1), page(true, Some("c"), 0)] {
            assert!(matches!(Pages::default().after(&broken), Err(ForgeError::Parse(_))), "{broken}");
        }
    }

    #[test]
    fn every_page_of_checks_asks_the_same_fields() {
        let fields = |q: &str| {
            let at = q.find("__typename").unwrap_or_else(|| panic!("no checks in {q}"));
            let end = q[at..].find("pageInfo").unwrap_or_else(|| panic!("no page info in {q}"));
            q[at..at + end].split_whitespace().collect::<Vec<_>>().join(" ")
        };
        assert_eq!(fields(FULL), fields(CHECK_PAGE));
    }

    #[test]
    fn a_check_is_a_job_to_run_again_only_with_a_workflow_run_and_an_id() {
        let run = json!({ "workflowRun": { "databaseId": 30_000_020_200_u64, "event": "push", "workflow": { "name": "CI" } } });
        let job = |id: Value, suite: &Value| {
            let c = check(&json!({ "__typename": "CheckRun", "name": "build", "status": "COMPLETED",
                "conclusion": "FAILURE", "databaseId": id, "checkSuite": suite }));
            (c.job, c.run)
        };
        let ran = Some("30000020200".to_owned());
        assert_eq!(job(json!(400_002_020_125_u64), &run), (Some("400002020125".to_owned()), ran.clone()));
        for unnumbered in [Value::Null, json!(0), json!(-4), json!("400002020125"), json!(4.5)] {
            assert_eq!(job(unnumbered.clone(), &run), (None, ran.clone()), "{unnumbered}");
        }
        let app = json!({ "workflowRun": null });
        assert_eq!(job(json!(500_002_020_127_u64), &app), (None, None), "another app's check run");
    }
}
