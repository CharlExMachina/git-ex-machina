//! What a provider says about pull requests, in the provider's terms but none of its formats:
//! GitHub, GitLab and Bitbucket all map onto these.

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

/// A person on the provider.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct User {
    pub login: String,
    /// Their display name, or their login when they haven't set one.
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PullState {
    Open,
    Draft,
    Merged,
    Closed,
}

impl PullState {
    pub fn word(self) -> &'static str {
        match self {
            PullState::Open => "Open",
            PullState::Draft => "Draft",
            PullState::Merged => "Merged",
            PullState::Closed => "Closed",
        }
    }
}

/// A branch name alone cannot identify a local checkout. A fork can use the same name.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum HeadRepository {
    Here,
    Fork(String),
    #[default]
    Unavailable,
}

impl PullSummary {
    pub fn local_branch(&self) -> Option<&str> {
        matches!(self.head_repo, HeadRepository::Here).then_some(&self.head_ref)
    }

    pub fn branch_label(&self) -> String {
        match &self.head_repo {
            HeadRepository::Here => self.head_ref.clone(),
            HeadRepository::Fork(name) => format!("{name}:{}", self.head_ref),
            HeadRepository::Unavailable => format!("{} (source unavailable)", self.head_ref),
        }
    }
}

/// A pull request as a list of them shows it: enough to find its commits in the history.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullSummary {
    pub number: u64,
    pub title: String,
    pub state: PullState,
    pub author: User,
    /// The branch it merges from, and the commit that branch is at.
    #[serde(default)]
    pub head_repo: HeadRepository,
    pub head_ref: String,
    pub head_sha: String,
    /// The branch it merges into.
    pub base_ref: String,
    /// The commit merging it made, once merged.
    pub merge_commit: Option<String>,
    /// Its page on the provider.
    pub url: String,
}

/// A pull request in full: the summary plus its review, its checks and its threads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pull {
    pub summary: PullSummary,
    /// The provider's id for it, which writes (a review) refer to.
    pub id: String,
    pub body: String,
    pub created: Timestamp,
    pub commits: u32,
    pub mergeable: Mergeable,
    /// What the repository's rules make of its reviews. None where they ask for none, which isn't
    /// an approval.
    #[serde(default)]
    pub decision: Option<Decision>,
    #[serde(default)]
    pub merge_state: MergeState,
    /// Who reviewed it, in the order they did, then who's still asked to.
    pub reviewers: Vec<Reviewer>,
    /// The teams asked to review it.
    #[serde(default)]
    pub teams: Vec<AskedTeam>,
    /// All checks on this head. A failed page leaves this empty and records the error.
    pub checks: Vec<Check>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checks_error: Option<String>,
    pub threads: Vec<Thread>,
    /// Why `threads` isn't all of them, when a page of them couldn't be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threads_error: Option<String>,
    /// Reviews and comments, oldest first: what the Conversation tab lists and counts.
    pub conversation: Vec<Event>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mergeable {
    Clean,
    Conflicts,
    Unknown,
}

/// What a repository that requires reviews concludes from the ones a pull request has.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Decision {
    Approved,
    ChangesRequested,
    /// It doesn't have every approving review it needs yet.
    ReviewRequired,
}

/// Whether the provider would merge it now, by the repository's rules.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MergeState {
    /// It would.
    Ready,
    /// It would, though a check no rule requires hasn't passed.
    Unstable,
    /// Not until its branch takes in what its base got since.
    Behind,
    /// Not until a rule is met: a review, a check, or another.
    Blocked,
    /// The provider hasn't said: it works it out again after every push.
    #[default]
    Unknown,
}

/// A team asked to review.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskedTeam {
    /// None when the token may not read it.
    pub name: Option<String>,
    pub requested_at: Option<Timestamp>,
}

impl AskedTeam {
    /// What it's called in a sentence: `the design team`.
    pub fn label(&self) -> String {
        self.name.as_ref().map_or_else(|| "a team".to_owned(), |n| format!("the {n} team"))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reviewer {
    pub user: User,
    /// Where they are now: asked, or else their verdict, or else that they commented.
    pub status: ReviewStatus,
    /// Their approval or request for changes, while it stands. Being asked again or commenting
    /// leaves it standing.
    #[serde(default)]
    pub verdict: Option<Verdict>,
    /// When they were last asked to review it, while they're still asked.
    #[serde(default)]
    pub requested_at: Option<Timestamp>,
    /// The latest reviewed commit, including reviews beyond the conversation page.
    #[serde(default)]
    pub reviewed_commit: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReviewStatus {
    Requested,
    Approved,
    ChangesRequested,
    Commented,
}

/// The provider's id for one job. Only the provider's answers make one, so a check runs again by
/// its own id, never by a name another workflow's job may share.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct JobId(pub(crate) String);

impl std::fmt::Display for JobId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    pub name: String,
    pub state: CheckState,
    /// What it says about itself: `failed at step 20`.
    pub title: String,
    /// How long it ran, once it finished.
    pub seconds: Option<u32>,
    /// The provider's id for the job, when it can be run again from here (a GitHub Actions job).
    #[serde(default)]
    pub job: Option<JobId>,
    /// The workflow run it belongs to, whose failed jobs can be run again together.
    #[serde(default)]
    pub run: Option<String>,
    /// That run's workflow, `CI`: what tells apart jobs of the same name in two workflows.
    #[serde(default)]
    pub workflow: Option<String>,
    /// What started that run, `push` or `pull_request`: what tells apart one workflow's two runs.
    #[serde(default)]
    pub event: Option<String>,
}

impl Check {
    /// The job to run again, when that's what this check can do from here: it failed, and it's one
    /// the provider runs itself.
    pub fn rerunnable(&self) -> Option<&JobId> {
        self.job.as_ref().filter(|_| self.state == CheckState::Failed)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CheckState {
    Pending,
    Passed,
    Failed,
    Skipped,
}

/// Which side of a diff a line is on: as it was, or as the pull request leaves it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Side {
    Old,
    New,
}

/// Comments on one line of the diff, replies included.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thread {
    pub id: String,
    pub path: String,
    /// None when the line no longer exists in the diff (an outdated thread).
    pub line: Option<u32>,
    pub side: Side,
    pub resolved: bool,
    pub comments: Vec<Comment>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Comment {
    pub author: User,
    pub body: String,
    pub at: Timestamp,
}

/// An entry in a pull request's conversation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Event {
    Review {
        author: User,
        status: ReviewStatus,
        body: String,
        at: Timestamp,
        /// The head the reviewer saw. Commit dates don't tell us when someone pushed.
        #[serde(default)]
        commit: Option<String>,
    },
    Comment(Comment),
}

impl Event {
    pub fn at(&self) -> Timestamp {
        match self {
            Event::Review { at, .. } => *at,
            Event::Comment(c) => c.at,
        }
    }
}

/// What a review concludes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Verdict {
    #[default]
    Comment,
    Approve,
    RequestChanges,
}

/// A comment on a line, not yet sent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewComment {
    pub path: String,
    pub line: u32,
    pub side: Side,
    pub body: String,
}

/// A reply to a thread, not yet sent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reply {
    pub thread: String,
    pub body: String,
}

/// A review to send, all at once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Submission {
    pub verdict: Verdict,
    pub body: String,
    pub comments: Vec<NewComment>,
    pub replies: Vec<Reply>,
}

impl Pull {
    pub fn failing(&self) -> impl Iterator<Item = &Check> {
        self.checks.iter().filter(|c| c.state == CheckState::Failed)
    }

    pub fn approvals(&self) -> usize {
        self.reviewers.iter().filter(|r| r.status == ReviewStatus::Approved).count()
    }

    /// `login`'s place in the review: None when they're neither asked nor have reviewed.
    pub fn review_of(&self, login: &str) -> Option<ReviewStatus> {
        self.reviewers.iter().find(|r| r.user.login == login).map(|r| r.status)
    }

    /// Threads no one has resolved.
    pub fn unresolved(&self) -> usize {
        self.threads.iter().filter(|t| !t.resolved).count()
    }
}
