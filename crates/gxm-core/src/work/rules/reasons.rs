//! Whether a pull request can merge, and why not: what its author does next, where its review
//! stands, and every reason it's stuck. GitHub's own answers (its review decision and its merge
//! state) have the last word, and what it hasn't said isn't guessed.

use jiff::Timestamp;

use super::{ThreadState, Tone, asked_since, days, first_name, unresolved};
use crate::forge::model::{
    AskedTeam, CheckState, Decision, MergeState, Mergeable, Pull, PullState, ReviewStatus, Reviewer, Thread, User,
    Verdict,
};
use crate::work::conflicts::Conflict;

/// What a row of your own offers next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// It conflicts with its base.
    ResolveConflicts,
    /// Approved, no check failing or running, and the provider would merge it.
    Merge,
    /// Waiting on something, said in a word or two: `Draft`, `Changes asked`.
    Wait(&'static str),
}

/// What's next for `pull`, from its author's side.
pub fn next(pull: &Pull) -> Next {
    if pull.mergeable == Mergeable::Conflicts {
        Next::ResolveConflicts
    } else if pull.summary.state == PullState::Draft {
        Next::Wait("Draft")
    } else if changes_asked(pull).is_some() {
        Next::Wait("Changes asked")
    } else if pull.checks_error.is_some() {
        Next::Wait("Checks unavailable")
    } else if pull.failing().next().is_some() {
        Next::Wait("Checks failing")
    } else if running(pull) > 0 {
        Next::Wait("Checks running")
    } else if pull.decision == Some(Decision::ReviewRequired) {
        Next::Wait("Review required")
    } else if !approved(pull) {
        Next::Wait("In review")
    } else {
        match held(pull) {
            None => Next::Merge,
            Some(Reason::Behind(_)) => Next::Wait("Behind its base"),
            Some(Reason::ChecksUnsettled) => Next::Wait("Checks unsettled"),
            Some(Reason::Computing) => Next::Wait("Checking"),
            Some(_) => Next::Wait("Blocked"),
        }
    }
}

/// What keeps `pull` from being merged now, or None when nothing does. A missing approval counts
/// only where the repository asks for one: elsewhere that's the person's call.
pub fn held_back(pull: &Pull) -> Option<Reason> {
    let running = running(pull);
    let failing = pull.failing().count();
    Some(if pull.mergeable == Mergeable::Conflicts {
        Reason::Conflicts(Conflict { base: pull.summary.base_ref.clone(), files: Vec::new(), since: None })
    } else if pull.summary.state == PullState::Draft {
        Reason::Draft
    } else if let Some(who) = changes_asked(pull) {
        Reason::ChangesAsked(who)
    } else if pull.checks_error.is_some() {
        Reason::ChecksUnavailable
    } else if failing > 0 {
        Reason::Failing(failing)
    } else if running > 0 {
        Reason::Running(running)
    } else if pull.decision == Some(Decision::ReviewRequired) {
        Reason::ReviewRequired { approvals: pull.approvals() }
    } else {
        return held(pull);
    })
}

/// Whose request for changes stands: commenting since, or being asked again, doesn't lift it.
/// None when no one's does.
fn changes_asked(pull: &Pull) -> Option<String> {
    let by = names(pull, |r| r.verdict == Some(Verdict::RequestChanges));
    if by.is_empty() {
        // The provider counts one we can't see.
        return (pull.decision == Some(Decision::ChangesRequested)).then(|| "Someone".to_owned());
    }
    Some(and_list(&by))
}

/// Enough reviewers approved: as many as the repository asks for, or anyone where it asks for
/// none.
fn approved(pull: &Pull) -> bool {
    match pull.decision {
        Some(decision) => decision == Decision::Approved,
        None => pull.approvals() > 0,
    }
}

fn running(pull: &Pull) -> usize {
    pull.checks.iter().filter(|c| c.state == CheckState::Pending).count()
}

/// Why the provider itself wouldn't merge `pull`, or None when it would.
fn held(pull: &Pull) -> Option<Reason> {
    match pull.merge_state {
        MergeState::Ready if pull.mergeable == Mergeable::Clean => None,
        MergeState::Ready | MergeState::Unknown => Some(Reason::Computing),
        MergeState::Behind => Some(Reason::Behind(pull.summary.base_ref.clone())),
        MergeState::Blocked => Some(Reason::Blocked),
        MergeState::Unstable => Some(Reason::ChecksUnsettled),
    }
}

/// Where the review of your pull request stands, in a few words, and its tone: `Kenji
/// reviewed`, `Lea asked for changes`, `Kenji approved`.
pub fn review_state(pull: &Pull) -> (String, Tone) {
    if pull.summary.state == PullState::Draft {
        return ("not ready for review".to_owned(), Tone::Quiet);
    }
    let short = pull.decision == Some(Decision::ReviewRequired);
    if let Some(who) = changes_asked(pull) {
        return (format!("{who} asked for changes"), Tone::Warn);
    }
    let approvals = names(pull, |r| r.status == ReviewStatus::Approved);
    if !approvals.is_empty() {
        let who = and_list(&approvals);
        return if short {
            (format!("{who} approved, another review is required"), Tone::Quiet)
        } else {
            (format!("{who} approved"), Tone::Good)
        };
    }
    let commented = names(pull, |r| r.status == ReviewStatus::Commented);
    let said = if pull.decision == Some(Decision::Approved) {
        return ("approved".to_owned(), Tone::Good);
    } else if !commented.is_empty() {
        format!("{} reviewed", and_list(&commented))
    } else if let Some((who, _)) = waiting_on(pull, false) {
        format!("waiting on {who}")
    } else if short {
        "needs a review".to_owned()
    } else {
        "no reviewers yet".to_owned()
    };
    (said, Tone::Quiet)
}

/// The people `which` picks among `pull`'s reviewers, as a sentence calls them.
fn names(pull: &Pull, which: impl Fn(&Reviewer) -> bool) -> Vec<String> {
    pull.reviewers.iter().filter(|r| which(r)).map(|r| first_name(&r.user).to_owned()).collect()
}

/// Who still has to answer a request to review `pull`, people and then teams, and since when.
/// While `changes` are asked for, only who asked for them can lift that, so no one else counts.
fn waiting_on(pull: &Pull, changes: bool) -> Option<(String, Timestamp)> {
    let counts =
        |r: &&Reviewer| r.status == ReviewStatus::Requested && (!changes || r.verdict == Some(Verdict::RequestChanges));
    let people = pull.reviewers.iter().filter(counts);
    let teams = pull.teams.iter().filter(|_| !changes);
    let since = people.clone().filter_map(|r| r.requested_at).chain(teams.clone().filter_map(|t| t.requested_at)).min();
    let who: Vec<String> = people.map(|r| first_name(&r.user).to_owned()).chain(teams.map(AskedTeam::label)).collect();
    (!who.is_empty()).then(|| (and_list(&who), since.unwrap_or(pull.created)))
}

/// `Kenji`, `Kenji and Lea`, `Kenji, Lea and Jo`.
fn and_list(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// One reason a pull request isn't moving.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reason {
    Conflicts(Conflict),
    Failing(usize),
    ChecksUnavailable,
    /// Some of its threads couldn't be read, so one may be waiting unseen.
    ThreadsUnavailable,
    /// Threads that need the viewer: how many, whose (when one person's), and since when.
    Unanswered {
        count: usize,
        from: Option<String>,
        since: Timestamp,
    },
    ChangesAsked(String),
    /// The viewer was asked to review it.
    Asked(Timestamp),
    Running(usize),
    Draft,
    /// Its reviewers haven't answered yet.
    WaitingOn {
        who: String,
        since: Timestamp,
    },
    NoReviewers,
    /// The repository asks for more approvals than the ones it has.
    ReviewRequired {
        approvals: usize,
    },
    /// It has to take in what its base, named here, got since.
    Behind(String),
    /// The provider holds it for a rule it doesn't name.
    Blocked,
    /// The provider says a check hasn't passed, though none here says so.
    ChecksUnsettled,
    /// The provider doesn't know yet whether it can merge.
    Computing,
    /// Nothing: approved, clean, and every check that reported passed.
    Ready {
        /// None reported, which isn't the same as passing.
        unchecked: bool,
    },
}

impl Reason {
    pub fn tone(&self) -> Tone {
        match self {
            Reason::Conflicts(_) | Reason::Failing(_) | Reason::ChecksUnavailable | Reason::ThreadsUnavailable => {
                Tone::Bad
            }
            Reason::Unanswered { .. }
            | Reason::ChangesAsked(_)
            | Reason::Asked(_)
            | Reason::NoReviewers
            | Reason::ReviewRequired { .. }
            | Reason::Behind(_)
            | Reason::Blocked
            | Reason::ChecksUnsettled => Tone::Warn,
            Reason::Running(_) | Reason::Draft | Reason::WaitingOn { .. } | Reason::Computing => Tone::Quiet,
            Reason::Ready { .. } => Tone::Good,
        }
    }

    pub fn sentence(&self, now: Timestamp) -> String {
        let plural = |n: usize, one: &str, many: &str| if n == 1 { format!("1 {one}") } else { format!("{n} {many}") };
        match self {
            Reason::Conflicts(c) => c.sentence(),
            Reason::Failing(n) => format!("{} failing", plural(*n, "check is", "checks are")),
            Reason::ChecksUnavailable => "Some checks unavailable. Refresh to try again.".to_owned(),
            Reason::ThreadsUnavailable => "Some review threads unavailable. Refresh to try again.".to_owned(),
            Reason::Running(n) => format!("{} still running", plural(*n, "check is", "checks are")),
            Reason::Unanswered { count, from, since } => {
                let what = match (count, from) {
                    (1, Some(who)) => format!("{who}'s comment"),
                    (n, Some(who)) => format!("{n} of {who}'s comments"),
                    (n, None) => plural(*n, "comment", "comments"),
                };
                match days(*since, now) {
                    0 => format!("You haven't answered {what} yet"),
                    d => format!("You haven't answered {what} in {}", plural(d as usize, "day", "days")),
                }
            }
            Reason::ChangesAsked(who) => format!("{who} asked for changes"),
            Reason::Asked(since) => match days(*since, now) {
                0 => "You were asked to review it today".to_owned(),
                1 => "You were asked to review it yesterday".to_owned(),
                d => format!("You were asked to review it {d} days ago"),
            },
            Reason::Draft => "It's still a draft".to_owned(),
            Reason::WaitingOn { who, since } => match days(*since, now) {
                0 => format!("Waiting on {who}'s review"),
                d => format!("Waiting on {who}'s review for {}", plural(d as usize, "day", "days")),
            },
            Reason::NoReviewers => "No one is asked to review it".to_owned(),
            Reason::ReviewRequired { approvals } => {
                format!(
                    "It needs {} approving review before it can merge",
                    if *approvals > 0 { "another" } else { "an" }
                )
            }
            Reason::Behind(base) => format!("It's behind {base}: update its branch before it can merge"),
            Reason::Blocked => "GitHub won't merge it yet: a rule of the repository isn't met".to_owned(),
            Reason::ChecksUnsettled => "GitHub says a check hasn't passed. Refresh to see which.".to_owned(),
            Reason::Computing => "GitHub is still working out whether it can merge".to_owned(),
            Reason::Ready { unchecked: false } => "Approved and every check passed: ready to merge".to_owned(),
            Reason::Ready { unchecked: true } => "Approved, and no checks have reported: ready to merge".to_owned(),
        }
    }
}

/// Why `pull` is stuck, worst first. `conflict` is what git found when the provider reports
/// conflicts.
pub fn stuck(pull: &Pull, viewer: &str, conflict: Option<&Conflict>) -> Vec<Reason> {
    let mut out = Vec::new();
    if pull.mergeable == Mergeable::Conflicts {
        let base = pull.summary.base_ref.clone();
        out.push(Reason::Conflicts(conflict.cloned().unwrap_or(Conflict { base, files: Vec::new(), since: None })));
    }
    if pull.checks_error.is_some() {
        out.push(Reason::ChecksUnavailable);
    }
    if pull.threads_error.is_some() {
        out.push(Reason::ThreadsUnavailable);
    }
    let failing = pull.failing().count();
    if failing > 0 {
        out.push(Reason::Failing(failing));
    }
    out.extend(unanswered(pull, viewer));
    if let Some(since) = asked_since(pull, viewer) {
        out.push(Reason::Asked(since));
    }
    if pull.summary.author.login == viewer {
        out.extend(review(pull));
    }
    // Running checks matter once none fails. Said only then, re-running a failed check doesn't
    // add a line, which would move what's below it under the pointer.
    let running = running(pull);
    if running > 0 && failing == 0 {
        out.push(Reason::Running(running));
    }
    // What GitHub holds it for, once nothing above says why. An unanswered comment might be why,
    // or might not.
    let explained = out.iter().any(|r| !matches!(r, Reason::Unanswered { .. } | Reason::ThreadsUnavailable));
    if !explained && approved(pull) && changes_asked(pull).is_none() && pull.summary.state == PullState::Open {
        match held(pull) {
            Some(why) => out.push(why),
            None if out.is_empty() => out.push(Reason::Ready { unchecked: pull.checks.is_empty() }),
            None => {}
        }
    }
    out
}

/// The threads of `pull` that wait on the viewer, as one reason.
fn unanswered(pull: &Pull, viewer: &str) -> Option<Reason> {
    let needs: Vec<&Thread> =
        unresolved(pull, viewer).into_iter().filter(|(_, s)| *s == ThreadState::NeedsYou).map(|(t, _)| t).collect();
    let since = needs.iter().filter_map(|t| t.comments.last().map(|c| c.at)).min()?;
    let mut from: Vec<&User> = needs.iter().filter_map(|t| t.comments.last().map(|c| &c.author)).collect();
    from.dedup_by(|a, b| a.login == b.login);
    let from = if from.len() == 1 { Some(first_name(from[0]).to_owned()) } else { None };
    Some(Reason::Unanswered { count: needs.len(), from, since })
}

/// What the review of the viewer's own `pull` still needs.
fn review(pull: &Pull) -> Vec<Reason> {
    let mut out = Vec::new();
    let changes = changes_asked(pull);
    if let Some(who) = &changes {
        out.push(Reason::ChangesAsked(who.clone()));
    }
    if pull.summary.state == PullState::Draft {
        out.push(Reason::Draft);
        return out;
    }
    if changes.is_none() && approved(pull) {
        return out;
    }
    let commented = pull.reviewers.iter().any(|r| r.status == ReviewStatus::Commented);
    let approvals = pull.approvals();
    out.extend(match waiting_on(pull, changes.is_some()) {
        Some((who, since)) => Some(Reason::WaitingOn { who, since }),
        None if changes.is_some() => None,
        None if pull.decision == Some(Decision::ReviewRequired) && (commented || approvals > 0) => {
            Some(Reason::ReviewRequired { approvals })
        }
        None => (!commented).then_some(Reason::NoReviewers),
    });
    out
}
