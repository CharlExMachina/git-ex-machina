//! GitHub, through its GraphQL API: one request per question, and a review sent as one
//! pending review that collects every comment and reply, then is submitted.

pub mod account;
mod parse;
mod queries;

use std::collections::HashMap;

use serde_json::{Value, json};

use super::model::{Check, JobId, Pull, PullSummary, Side, Submission, User, Verdict};
use super::{Forge, ForgeError, http};
use crate::remote::Provider;
use parse::{Pages, bad, check, nodes, pull, summary, take, text, threads, user};
use queries::{CHECK_PAGE, FULL, SUMMARY, TEAM, THREAD_PAGE};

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

    /// Runs one operation; GraphQL reports failures in `errors`, beside or instead of `data`.
    fn run(&self, operation: &str, query: &str, variables: &Value) -> Result<Value, ForgeError> {
        let body = json!({ "operationName": operation, "query": query, "variables": variables });
        let answer = http::post_json(&self.endpoint, &self.token, &body)?;
        let errors = &answer["errors"];
        if !errors.is_null() && errors.as_array().is_none_or(|e| !e.is_empty()) {
            let said = errors[0]["message"].as_str().unwrap_or("GitHub refused the request");
            return Err(ForgeError::Api(said.to_owned()));
        }
        match take(answer, &["data"]) {
            data @ Value::Object(_) => Ok(data),
            _ => Err(bad("data")),
        }
    }

    /// Runs a query that reads pull requests in full. A token that may not read the organisation
    /// can't ask what a team is called, and GitHub refuses all of it: then it asks without.
    fn run_in_full(&self, operation: &str, query: &str, variables: &Value) -> Result<Value, ForgeError> {
        match self.run(operation, query, variables) {
            Err(ForgeError::Api(_)) => self.run(operation, &query.replace(TEAM, ""), variables),
            answered => answered,
        }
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
            let mut repository = take(self.run(operation, &query, &vars)?, &["repository"]);
            let answers = repository.as_object_mut().ok_or_else(|| bad("repository"))?;
            out.extend((0..chunk.len()).map(|i| answers.remove(&format!("a{i}")).unwrap_or_default()));
        }
        Ok(out)
    }
}

/// How many items [`GitHub::ask_each`] asks about in one request, which keeps it far under
/// GitHub's limits however many worktrees or commits there are.
const ASKS_PER_QUERY: usize = 50;

impl Forge for GitHub {
    fn provider(&self) -> Provider {
        Provider::GitHub
    }

    fn viewer(&self) -> Result<User, ForgeError> {
        let data = self.run("Viewer", "query Viewer { viewer { login name } }", &json!({}))?;
        // Only a deleted account has no user, and it has no token either.
        if data["viewer"].is_null() { Err(bad("viewer")) } else { user(&data["viewer"]) }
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
        nodes(&repo["open"])?.iter().chain(&nodes(&repo["merged"])?).map(summary).collect()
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
        let data = self.run_in_full("Pull", &query, &vars)?;
        let pr = data["repository"].get("pullRequest").ok_or_else(|| bad("pull request"))?;
        if pr.is_null() {
            return Err(ForgeError::Api(format!("there's no pull request #{number}")));
        }
        pull(pr, Ok(self.checks(pr)?), Ok(self.threads(pr)?))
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
        // Thirty in full keeps each page under GitHub's limit of 500,000 nodes a query: 100 threads
        // of 100 comments each are most of it.
        vars["first"] = json!(30);
        let mut out = Vec::new();
        let mut pages = Pages::default();
        loop {
            let data = self.run_in_full("OpenPulls", &query, &vars)?;
            let page = &data["repository"]["pullRequests"];
            for p in nodes(page)? {
                out.push(pull(&p, self.checks(&p), self.threads(&p))?);
            }
            let Some(after) = pages.after(page)? else { return Ok(out) };
            vars["after"] = json!(after);
        }
    }

    fn proposed(&self, branches: &[&str]) -> Result<Vec<String>, ForgeError> {
        // Pushed to a fork by its address, git keeps no record of where a branch went. One the
        // viewer opened from a branch of that name is this work.
        let ours = |p: &Value| p["isCrossRepository"] == false || p["viewerDidAuthor"] == true;
        let mut proposed = self.came_from(branches, &ours)?;
        let rest: Vec<&str> = branches.iter().copied().filter(|b| !proposed.iter().any(|p| p == b)).collect();
        if rest.is_empty() {
            return Ok(proposed);
        }
        // A fork's work is proposed to the repository it was forked from, which is where its pull
        // requests are.
        let query = "query Parent($owner: String!, $name: String!) {
  repository(owner: $owner, name: $name) { nameWithOwner parent { name owner { login } } }
}";
        let data = self.run("Parent", query, &self.repo_vars())?;
        let (here, parent) = (&data["repository"]["nameWithOwner"], &data["repository"]["parent"]);
        if parent.is_null() {
            return Ok(proposed);
        }
        let here = text(here)?;
        let parent = GitHub {
            endpoint: self.endpoint.clone(),
            rest: self.rest.clone(),
            token: self.token.clone(),
            owner: text(&parent["owner"]["login"])?,
            name: text(&parent["name"])?,
        };
        let from_here =
            |p: &Value| p["headRepository"]["nameWithOwner"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(&here));
        proposed.extend(parent.came_from(&rest, &from_here)?);
        Ok(proposed)
    }

    fn landed_by(&self, commits: &[&str]) -> Result<HashMap<String, u64>, ForgeError> {
        let field = "object(oid: $it) { ... on Commit {
      associatedPullRequests(first: 10) { nodes { number state mergeCommit { oid } } } } }";
        let answers = self.ask_each("LandedBy", "GitObjectID!", field, commits)?;
        let mut out = HashMap::new();
        for (commit, a) in commits.iter().zip(answers) {
            // A commit not on the default branch also lists the open pull requests that hold it.
            let merged: Vec<Value> = nodes(&a["associatedPullRequests"])
                .unwrap_or_default()
                .into_iter()
                .filter(|p| p["state"] == "MERGED")
                .collect();
            let made = merged.iter().find(|p| p["mergeCommit"]["oid"] == *commit).or(merged.first());
            if let Some(n) = made.and_then(|p| p["number"].as_u64()) {
                out.insert((*commit).to_owned(), n);
            }
        }
        Ok(out)
    }

    fn rerun_check(&self, job: &JobId) -> Result<(), ForgeError> {
        self.rerun(&format!("jobs/{job}/rerun")).map_err(ForgeError::Api)
    }

    fn rerun_failed(&self, pull: &Pull) -> Result<(), ForgeError> {
        if pull.checks_error.is_some() {
            return Err(ForgeError::Api("Refresh the checks before re-running them".to_owned()));
        }
        // Ask each run once. GitHub refuses a second ask, as the run's failed jobs are queued by then.
        let mut asked = std::collections::HashSet::new();
        let runs: Vec<&str> = pull.failing().filter_map(|c| c.run.as_deref()).filter(|r| asked.insert(*r)).collect();
        if runs.is_empty() {
            return Err(ForgeError::Api("none of its failed checks can be run again from here".to_owned()));
        }
        // The runs refused, by why: one reason often covers them all.
        let mut refused: Vec<(String, Vec<&str>)> = Vec::new();
        for run in &runs {
            if let Err(why) = self.rerun(&format!("runs/{run}/rerun-failed-jobs")) {
                match refused.iter_mut().find(|(known, _)| *known == why) {
                    Some((_, runs)) => runs.push(run),
                    None => refused.push((why, vec![run])),
                }
            }
        }
        if refused.is_empty() {
            return Ok(());
        }
        let queued = runs.len() - refused.iter().map(|(_, runs)| runs.len()).sum::<usize>();
        let mut said = format!("Queued {queued} of {} workflow runs.", runs.len());
        for (why, runs) in &refused {
            said.push_str(&format!(" Not run {}: {why}", runs.join(", ")));
        }
        Err(ForgeError::Api(said))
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
        let sent = self.run(
            "SubmitReview",
            "mutation SubmitReview($reviewId: ID!, $event: PullRequestReviewEvent!, $body: String) {
  submitPullRequestReview(input: {pullRequestReviewId: $reviewId, event: $event, body: $body}) { pullRequestReview { id state } }
}",
            &json!({ "reviewId": review_id, "event": event, "body": review.body }),
        )?;
        text(&sent["submitPullRequestReview"]["pullRequestReview"]["state"]).map(drop)
    }
}

impl GitHub {
    /// Of `branches`, those a pull request here came from, with `ours` telling this repository's
    /// own from another's branch of the same name.
    fn came_from(&self, branches: &[&str], ours: &dyn Fn(&Value) -> bool) -> Result<Vec<String>, ForgeError> {
        let field = "pullRequests(headRefName: $it, states: [OPEN, CLOSED, MERGED], first: 20) {
            nodes { isCrossRepository viewerDidAuthor headRepository { nameWithOwner } } pageInfo { hasNextPage endCursor }
        }";
        let answers = self.ask_each("Proposed", "String!", field, branches)?;
        let mut found = Vec::new();
        for (&branch, mut page) in branches.iter().zip(answers) {
            let mut vars = self.repo_vars();
            vars["branch"] = json!(branch);
            let mut pages = Pages::default();
            loop {
                if nodes(&page)?.iter().any(ours) {
                    found.push(branch.to_owned());
                    break;
                }
                let Some(after) = pages.after(&page)? else { break };
                vars["after"] = json!(after);
                let query = "query ProposedPage($owner: String!, $name: String!, $branch: String!, $after: String!) {
                    repository(owner: $owner, name: $name) {
                        pullRequests(headRefName: $branch, states: [OPEN, CLOSED, MERGED], first: 100, after: $after) {
                            nodes { isCrossRepository viewerDidAuthor headRepository { nameWithOwner } }
                            pageInfo { hasNextPage endCursor }
                        }
                    }
                }";
                page = take(self.run("ProposedPage", query, &vars)?, &["repository", "pullRequests"]);
            }
        }
        Ok(found)
    }

    /// Asks GitHub Actions to run `what` again, or says why not: GitHub's own words, as it refuses
    /// for several reasons with one status, then what the person can do.
    fn rerun(&self, what: &str) -> Result<(), String> {
        let url = format!("{}/repos/{}/{}/actions/{what}", self.rest, self.owner, self.name);
        let (status, answer) = http::answer("POST", &url, &self.token, None).map_err(|e| e.to_string())?;
        let advice = match status {
            200..=299 => return Ok(()),
            401 => return Err(ForgeError::Status(401).to_string()),
            403 | 429 if http::said(&answer).is_some_and(|s| s.contains("rate limit")) => {
                "Wait a few minutes, then try again."
            }
            403 => {
                "Running checks again takes write access to the repository, and a run that has finished and is under \
                 30 days old."
            }
            404 => "It may be gone, or this sign-in can't see it. Refresh the checks.",
            _ => "Try again, or run it from GitHub.",
        };
        let said = http::said(&answer).unwrap_or_else(|| "no reason given".to_owned());
        Err(format!("GitHub refused ({status}): {}. {advice}", said.trim_end_matches('.')))
    }

    /// Every node of a connection of the object `id`, whose first page is `first`. The next ones
    /// answer `query`, as `name`.
    fn every(
        &self,
        first: &Value,
        id: &Value,
        (operation, query, name): (&str, &str, &str),
    ) -> Result<Vec<Value>, ForgeError> {
        let mut out = nodes(first)?;
        let mut pages = Pages::default();
        let mut after = pages.after(first)?;
        while let Some(cursor) = after {
            let vars = json!({ "id": text(id)?, "after": cursor });
            let page = take(self.run(operation, query, &vars)?, &["node", name]);
            out.extend(nodes(&page)?);
            after = pages.after(&page)?;
        }
        Ok(out)
    }

    /// Every check on `pr`'s newest commit. The first page came with it; the rest are asked of
    /// that commit's rollup by its id, so a push between pages can't mix two commits' checks.
    fn checks(&self, pr: &Value) -> Result<Vec<Check>, ForgeError> {
        let rollup = &pr["lastCommit"]["nodes"][0]["commit"]["statusCheckRollup"];
        if rollup.is_null() {
            return Ok(Vec::new());
        }
        let all = self.every(&rollup["contexts"], &rollup["id"], ("CheckPage", CHECK_PAGE, "contexts"))?;
        Ok(all.iter().map(check).collect())
    }

    /// Every review thread of `pr`, whose first page came with it.
    fn threads(&self, pr: &Value) -> Result<Vec<super::model::Thread>, ForgeError> {
        threads(&self.every(&pr["reviewThreads"], &pr["id"], ("ThreadPage", THREAD_PAGE, "reviewThreads"))?)
    }

    pub(super) fn merge(&self, pull: &Pull, headline: &str) -> Result<(), ForgeError> {
        if pull.checks_error.is_some() {
            return Err(ForgeError::Api("Refresh the checks before merging".to_owned()));
        }
        let merged = self.run(
            "MergePull",
            "mutation MergePull($pullRequestId: ID!, $expectedHeadOid: GitObjectID!, $commitHeadline: String) {
  mergePullRequest(input: {pullRequestId: $pullRequestId, mergeMethod: SQUASH, expectedHeadOid: $expectedHeadOid, commitHeadline: $commitHeadline}) { pullRequest { state } }
}",
            &json!({ "pullRequestId": pull.id, "expectedHeadOid": pull.summary.head_sha, "commitHeadline": headline }),
        )?;
        text(&merged["mergePullRequest"]["pullRequest"]["state"]).map(drop)
    }
}

fn side_name(side: Side) -> &'static str {
    match side {
        Side::Old => "LEFT",
        Side::New => "RIGHT",
    }
}

#[cfg(test)]
mod tests;
