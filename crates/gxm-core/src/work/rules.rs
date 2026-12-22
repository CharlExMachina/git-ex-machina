//! The work list's rules, with no git and no network: given what the provider and git said,
//! which section each piece of work is in, how stale it is, why it's stuck and which threads
//! wait on the viewer.

use std::path::PathBuf;

use jiff::Timestamp;

pub use reasons::{Next, Reason, held_back, next, review_state, stuck};

use super::Local;
use crate::forge::model::{Check, CheckState, Event, Pull, PullState, ReviewStatus, Thread, User};

mod reasons;

/// The work list's sections, in the order they're listed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Section {
    /// Pull requests the viewer is asked to review and hasn't since the latest push.
    Review,
    /// The viewer's own open pull requests, drafts included.
    Yours,
    /// Worktrees whose branch has no pull request yet.
    Unproposed,
    /// Worktrees whose pull requests we couldn't check.
    Local,
}

impl Section {
    pub const ALL: [Section; 4] = [Section::Review, Section::Yours, Section::Unproposed, Section::Local];

    pub fn title(self) -> &'static str {
        match self {
            Section::Review => "Needs your review",
            Section::Yours => "Your open pull requests",
            Section::Unproposed => "Worktrees with no PR yet",
            Section::Local => "Local worktrees",
        }
    }
}

/// A piece of work: a pull request, or a worktree without a known pull request.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Item {
    Pull(u64),
    Worktree(PathBuf),
}

/// A row of the work list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub section: Section,
    pub item: Item,
    /// What its age counts from: the review request, the pull request's opening, or the
    /// worktree's last edit.
    pub since: Timestamp,
}

/// How a state reads at a glance: red, amber, green, or neither.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Bad,
    Warn,
    Good,
    Quiet,
}

/// How long something has waited, in the four steps the list colours ages by.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Staleness {
    /// Under two days.
    Fresh,
    /// Two to five days.
    Settled,
    /// Five to ten days.
    Aging,
    /// Ten days or more.
    Stale,
}

impl Staleness {
    pub fn of(since: Timestamp, now: Timestamp) -> Staleness {
        match days(since, now) {
            ..2 => Staleness::Fresh,
            2..5 => Staleness::Settled,
            5..10 => Staleness::Aging,
            _ => Staleness::Stale,
        }
    }

    /// A count's tone when this is its oldest: red once stale, amber while aging.
    pub fn tone(self) -> Tone {
        match self {
            Staleness::Stale => Tone::Bad,
            Staleness::Aging => Tone::Warn,
            Staleness::Fresh | Staleness::Settled => Tone::Quiet,
        }
    }
}

/// Whole days from `since` to `now`, never negative.
pub fn days(since: Timestamp, now: Timestamp) -> i64 {
    (now.as_second() - since.as_second()).max(0) / 86_400
}

/// An age as a bare number in its largest whole unit: `now`, `4m`, `5h`, `23d`.
pub fn age(since: Timestamp, now: Timestamp) -> String {
    match (now.as_second() - since.as_second()).max(0) {
        ..60 => "now".to_owned(),
        s @ ..3600 => format!("{}m", s / 60),
        s @ ..86_400 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86_400),
    }
}

/// What a person is called in a sentence: the first word of their name.
pub fn first_name(u: &User) -> &str {
    u.name.split_whitespace().next().unwrap_or(&u.login)
}

/// When the viewer was asked to review `pull`, if it's waiting on them: they're asked, it isn't
/// theirs or a draft, and they haven't reviewed its current commit. A request made
/// again after new commits brings it back.
pub fn asked_since(pull: &Pull, viewer: &str) -> Option<Timestamp> {
    if pull.summary.author.login == viewer || pull.summary.state != PullState::Open {
        return None;
    }
    let asked = pull.reviewers.iter().find(|r| r.user.login == viewer && r.status == ReviewStatus::Requested)?;
    if asked.reviewed_commit.as_ref() == Some(&pull.summary.head_sha)
        || pull.conversation.iter().any(|event| {
            matches!(event, Event::Review {author, commit: Some(sha), ..}
            if author.login == viewer && *sha == pull.summary.head_sha)
        })
    {
        return None;
    }
    Some(asked.requested_at.unwrap_or(pull.created))
}

/// The viewer's own open pull request, drafts included.
pub fn is_yours(pull: &Pull, viewer: &str) -> bool {
    pull.summary.author.login == viewer && matches!(pull.summary.state, PullState::Open | PullState::Draft)
}

/// The work list's rows, in order: each section oldest first. `branches_with_pulls` are the
/// branches any pull request (open, merged or closed) came from: a worktree on one of those
/// isn't waiting for a pull request. None when that couldn't be checked: then nothing says a
/// worktree has no pull request.
pub fn entries(
    viewer: Option<&str>,
    pulls: &[Pull],
    branches_with_pulls: Option<&[String]>,
    local: &Local,
) -> Vec<Entry> {
    let mut out = Vec::new();
    if let Some(viewer) = viewer {
        for p in pulls {
            let n = Item::Pull(p.summary.number);
            if let Some(since) = asked_since(p, viewer) {
                out.push(Entry { section: Section::Review, item: n, since });
            } else if is_yours(p, viewer) {
                out.push(Entry { section: Section::Yours, item: n, since: p.created });
            }
        }
    }
    for (w, since) in local.proposable() {
        let origin = local.on_origin(w, pulls);
        let proposed = pulls.iter().any(|p| local.tracks(w, &p.summary, pulls))
            || origin.is_some_and(|b| branches_with_pulls.is_some_and(|known| known.iter().any(|k| k == b)));
        if !proposed {
            let section =
                if branches_with_pulls.is_some() && origin.is_some() { Section::Unproposed } else { Section::Local };
            out.push(Entry { section, item: Item::Worktree(w.path.clone()), since });
        }
    }
    out.sort_by_key(|e| (e.section, e.since));
    out
}

/// Where an unresolved thread stands for the viewer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ThreadState {
    /// Someone else wrote last, to the viewer: on their own pull request, or in a thread they
    /// took part in.
    NeedsYou,
    /// The viewer wrote last; it's waiting on whoever they answered (None when no one else has
    /// written in it).
    Waiting(Option<User>),
    /// Others are talking; the viewer hasn't taken part.
    Others,
}

/// Where `thread` stands for `viewer` on `pull`; None once it's resolved (whatever its replies
/// say) or when it's empty. An outdated thread still counts.
pub fn thread_state(pull: &Pull, thread: &Thread, viewer: &str) -> Option<ThreadState> {
    let last = thread.comments.last()?;
    if thread.resolved {
        return None;
    }
    if last.author.login == viewer {
        let on = thread.comments.iter().rev().find(|c| c.author.login != viewer).map(|c| c.author.clone());
        return Some(ThreadState::Waiting(on));
    }
    let involved = pull.summary.author.login == viewer || thread.comments.iter().any(|c| c.author.login == viewer);
    Some(if involved { ThreadState::NeedsYou } else { ThreadState::Others })
}

/// The unresolved threads, those that need the viewer first and those waiting on others last.
pub fn unresolved<'a>(pull: &'a Pull, viewer: &str) -> Vec<(&'a Thread, ThreadState)> {
    let mut out: Vec<(&Thread, ThreadState)> =
        pull.threads.iter().filter_map(|t| thread_state(pull, t, viewer).map(|s| (t, s))).collect();
    out.sort_by_key(|(_, s)| match s {
        ThreadState::NeedsYou => 0,
        ThreadState::Others => 1,
        ThreadState::Waiting(_) => 2,
    });
    out
}

/// Someone other than its author has reviewed it or commented on a line.
pub fn reviewed(pull: &Pull) -> bool {
    let author = &pull.summary.author.login;
    !pull.threads.is_empty()
        || pull.conversation.iter().any(|e| matches!(e, Event::Review { author: a, .. } if a.login != *author))
}

/// A pull request's checks as the inspector lists them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checks<'a> {
    pub passed: usize,
    pub failed: usize,
    pub running: usize,
    /// Failed and running first, then the rest, each in the provider's order: a failed check
    /// run again keeps its row.
    pub rows: Vec<&'a Check>,
}

impl Checks<'_> {
    /// Everything that reported passed (or was skipped): one summary line says it all.
    pub fn all_passed(&self) -> bool {
        self.failed == 0 && self.running == 0
    }
}

/// What a person calls `check` among `all`, the pull request's checks: its name, unless another
/// check has it too. Then, as GitHub writes them, its workflow before it, `CI / build`, then
/// what started that workflow after it, `CI / build (push)`, until it's the only one; failing
/// that, its job too: `CI / build (push) · job 4012`.
pub fn check_label(check: &Check, all: &[Check]) -> String {
    let twins: Vec<&Check> = all.iter().filter(|c| c.name == check.name).collect();
    if twins.len() < 2 {
        return check.name.clone();
    }
    let in_workflow = |c: &Check| match &c.workflow {
        Some(w) => format!("{w} / {}", c.name),
        None => c.name.clone(),
    };
    let with_event = |c: &Check| match &c.event {
        Some(e) => format!("{} ({e})", in_workflow(c)),
        None => in_workflow(c),
    };
    for label in [&in_workflow as &dyn Fn(&Check) -> String, &with_event] {
        let mine = label(check);
        if twins.iter().filter(|c| label(c) == mine).count() == 1 {
            return mine;
        }
    }
    match &check.job {
        Some(job) => format!("{} · job {job}", with_event(check)),
        None => with_event(check),
    }
}

/// The checks, or None when none has reported: there may be none, or they may not have started.
pub fn checks(pull: &Pull) -> Option<Checks<'_>> {
    if pull.checks.is_empty() {
        return None;
    }
    let count = |s| pull.checks.iter().filter(|c| c.state == s).count();
    let mut rows: Vec<&Check> = pull.checks.iter().collect();
    rows.sort_by_key(|c| match c.state {
        CheckState::Failed | CheckState::Pending => 0,
        CheckState::Passed | CheckState::Skipped => 1,
    });
    Some(Checks {
        passed: count(CheckState::Passed),
        failed: count(CheckState::Failed),
        running: count(CheckState::Pending),
        rows,
    })
}

#[cfg(test)]
mod tests;
