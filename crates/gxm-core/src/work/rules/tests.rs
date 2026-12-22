use std::path::PathBuf;

use jiff::Timestamp;

use super::*;
use crate::forge::model::{
    AskedTeam, Comment, Decision, JobId, MergeState, Mergeable, PullSummary, Reviewer, Side, Verdict,
};
use crate::work::Conflict;
use crate::work::Worktree;

const NOW: &str = "2026-11-11T15:00:00Z";

fn at(s: &str) -> Timestamp {
    s.parse().unwrap_or_else(|e| panic!("{s}: {e}"))
}

fn ago(days: i64) -> Timestamp {
    at(NOW) - jiff::SignedDuration::from_hours(24 * days)
}

fn user(login: &str, name: &str) -> User {
    User { login: login.to_owned(), name: name.to_owned() }
}

fn ana() -> User {
    user("ana-ruiz", "Ana Ruiz")
}

fn kenji() -> User {
    user("kenji-mori", "Kenji Mori")
}

fn lea() -> User {
    user("lea-brandt", "Lea Brandt")
}

fn pull(number: u64, author: User, created: Timestamp) -> Pull {
    Pull {
        summary: PullSummary {
            number,
            title: format!("Pull {number}"),
            state: PullState::Open,
            author,
            head_repo: crate::forge::model::HeadRepository::Here,
            head_ref: format!("branch-{number}"),
            head_sha: "abc".to_owned(),
            base_ref: "main".to_owned(),
            merge_commit: None,
            url: String::new(),
        },
        id: format!("PR_{number}"),
        body: String::new(),
        created,
        commits: 1,
        mergeable: Mergeable::Clean,
        decision: None,
        merge_state: MergeState::Ready,
        teams: Vec::new(),
        reviewers: Vec::new(),
        checks: Vec::new(),
        checks_error: None,
        threads: Vec::new(),
        threads_error: None,
        conversation: Vec::new(),
    }
}

fn asked(who: User, when: Timestamp) -> Reviewer {
    Reviewer { requested_at: Some(when), ..review(who, ReviewStatus::Requested) }
}

fn review(who: User, status: ReviewStatus) -> Reviewer {
    let verdict = match status {
        ReviewStatus::Approved => Some(Verdict::Approve),
        ReviewStatus::ChangesRequested => Some(Verdict::RequestChanges),
        ReviewStatus::Requested | ReviewStatus::Commented => None,
    };
    Reviewer { user: who, status, verdict, requested_at: None, reviewed_commit: None }
}

fn reviewed_at(who: User, when: Timestamp) -> Event {
    Event::Review {
        author: who,
        status: ReviewStatus::Commented,
        body: String::new(),
        at: when,
        commit: Some("abc".to_owned()),
    }
}

fn thread(resolved: bool, line: Option<u32>, said: &[(User, Timestamp)]) -> Thread {
    Thread {
        id: "T".to_owned(),
        path: "src/a.rs".to_owned(),
        line,
        side: Side::New,
        resolved,
        comments: said.iter().map(|(u, t)| Comment { author: u.clone(), body: "…".to_owned(), at: *t }).collect(),
    }
}

fn check(name: &str, state: CheckState) -> Check {
    Check {
        name: name.to_owned(),
        state,
        title: String::new(),
        seconds: Some(60),
        job: None,
        run: None,
        workflow: None,
        event: None,
    }
}

fn worktree(name: &str, branch: Option<&str>, edited: Timestamp) -> Worktree {
    Worktree {
        path: PathBuf::from(format!("/w/{name}")),
        name: name.to_owned(),
        main: false,
        branch: branch.map(str::to_owned),
        midway: None,
        head: Some("h".to_owned()),
        unavailable: None,
        subject: None,
        upstream: None,
        push: None,
        changed: 0,
        conflicted: 0,
        unpushed: 0,
        behind: 0,
        behind_base: 0,
        edited: Some(edited),
    }
}

#[test]
fn a_review_waits_on_you_until_you_review_and_comes_back_when_asked_again_after_new_commits() {
    let mut p = pull(122, lea(), ago(20));
    assert_eq!(asked_since(&p, "ana-ruiz"), None, "not asked");
    p.reviewers.push(asked(ana(), ago(14)));
    assert_eq!(asked_since(&p, "ana-ruiz"), Some(ago(14)), "its age counts from the request");
    // Ana reviews; GitHub drops the request.
    p.reviewers.clear();
    p.conversation.push(reviewed_at(ana(), ago(3)));
    assert_eq!(asked_since(&p, "ana-ruiz"), None);
    // Asked again without new commits: she's seen this code.
    p.reviewers.push(asked(ana(), ago(2)));
    assert_eq!(asked_since(&p, "ana-ruiz"), None, "nothing new to review since her review");
    // New commits, then a new request: it's back, aged from the new request.
    p.summary.head_sha = "def".to_owned();
    p.reviewers = vec![asked(ana(), ago(1))];
    assert_eq!(asked_since(&p, "ana-ruiz"), Some(ago(1)));
    // Someone else's draft, or one's own pull request, never waits on a review from them.
    p.summary.state = PullState::Draft;
    assert_eq!(asked_since(&p, "ana-ruiz"), None);
    let mut own = pull(118, ana(), ago(23));
    own.reviewers.push(asked(ana(), ago(1)));
    assert_eq!(asked_since(&own, "ana-ruiz"), None);
}

#[test]
fn the_list_has_three_sections_each_oldest_first_and_nothing_merged() {
    let mut review_new = pull(135, kenji(), ago(5));
    review_new.reviewers.push(asked(ana(), ago(2)));
    let mut review_old = pull(122, lea(), ago(20));
    review_old.reviewers.push(asked(ana(), ago(14)));
    let mine_new = Pull {
        summary: PullSummary { state: PullState::Draft, ..pull(133, ana(), ago(1)).summary },
        ..pull(133, ana(), ago(1))
    };
    let mine_old = pull(118, ana(), ago(23));
    let theirs = pull(140, kenji(), ago(30));
    let pulls = vec![review_new, mine_new, theirs, review_old, mine_old];
    let mut main = worktree("atlas-web", Some("main"), ago(0));
    main.main = true;
    let worktrees = vec![
        main,
        worktree("passkeys", Some("branch-118"), ago(19)),
        worktree("badges", Some("ui/badges"), at("2026-11-11T14:56:00Z")),
        worktree("old", Some("ui/old"), ago(40)),
        worktree("landed", Some("feature/landed"), ago(9)),
        worktree("detached", None, ago(2)),
    ];
    let local =
        Local { repo: "/w".into(), base: "main".into(), base_ref: "refs/remotes/origin/main".into(), worktrees };
    let e = entries(Some("ana-ruiz"), &pulls, Some(&["feature/landed".to_owned()]), &local);
    let rows: Vec<(Section, String)> = e
        .iter()
        .map(|e| {
            let what = match &e.item {
                Item::Pull(n) => format!("#{n}"),
                Item::Worktree(p) => p.display().to_string(),
            };
            (e.section, what)
        })
        .collect();
    let want = [
        (Section::Review, "#122"),
        (Section::Review, "#135"),
        (Section::Yours, "#118"),
        (Section::Yours, "#133"),
        (Section::Unproposed, "/w/old"),
        (Section::Unproposed, "/w/badges"),
    ];
    assert_eq!(rows, want.map(|(s, w)| (s, w.to_owned())), "#140 isn't Ana's business; landed's PR merged");
}

#[test]
fn a_thread_needs_you_when_someone_else_wrote_last_and_waits_when_you_did() {
    let mut p = pull(118, ana(), ago(23));
    p.threads = vec![
        thread(false, Some(88), &[(kenji(), ago(19))]),
        thread(false, Some(121), &[(kenji(), ago(19)), (ana(), ago(18))]),
        thread(true, Some(5), &[(kenji(), ago(19))]),
        // Outdated: its line is gone, but it's still unanswered.
        thread(false, None, &[(kenji(), ago(19)), (ana(), ago(18)), (kenji(), ago(17))]),
    ];
    let states: Vec<ThreadState> = unresolved(&p, "ana-ruiz").into_iter().map(|(_, s)| s).collect();
    assert_eq!(states, [ThreadState::NeedsYou, ThreadState::NeedsYou, ThreadState::Waiting(Some(kenji()))]);

    // On someone else's pull request, only threads Ana took part in are hers.
    let mut theirs = pull(131, lea(), ago(1));
    theirs.threads = vec![
        thread(false, Some(5), &[(kenji(), ago(1)), (lea(), ago(1))]),
        thread(false, Some(9), &[(ana(), ago(1)), (lea(), ago(0))]),
    ];
    let states: Vec<ThreadState> = unresolved(&theirs, "ana-ruiz").into_iter().map(|(_, s)| s).collect();
    assert_eq!(states, [ThreadState::NeedsYou, ThreadState::Others]);
}

#[test]
fn stuck_says_why_worst_first() {
    let now = at(NOW);
    let mut p = pull(118, ana(), ago(23));
    p.mergeable = Mergeable::Conflicts;
    p.reviewers.push(review(kenji(), ReviewStatus::Commented));
    p.conversation.push(reviewed_at(kenji(), ago(19)));
    p.checks = vec![
        check("build", CheckState::Passed),
        check("e2e / safari", CheckState::Failed),
        check("e2e / firefox", CheckState::Failed),
    ];
    p.threads = vec![
        thread(false, Some(88), &[(kenji(), ago(19))]),
        thread(false, Some(140), &[(kenji(), ago(19))]),
        thread(false, Some(121), &[(kenji(), ago(19)), (ana(), ago(18))]),
    ];
    let conflict = Conflict { base: "main".to_owned(), files: vec!["src/sidebar.rs".to_owned()], since: Some(121) };
    let why: Vec<(Tone, String)> =
        stuck(&p, "ana-ruiz", Some(&conflict)).iter().map(|r| (r.tone(), r.sentence(now))).collect();
    assert_eq!(
        why,
        [
            (Tone::Bad, "Conflicts with main in src/sidebar.rs, since #121 landed".to_owned()),
            (Tone::Bad, "2 checks are failing".to_owned()),
            (Tone::Warn, "You haven't answered 2 of Kenji's comments in 19 days".to_owned()),
        ]
    );
    assert_eq!(next(&p), Next::ResolveConflicts);

    // A review request, and nothing else wrong.
    let mut r = pull(122, lea(), ago(20));
    r.reviewers.push(asked(ana(), ago(14)));
    r.checks = vec![check("build", CheckState::Passed)];
    let why: Vec<String> = stuck(&r, "ana-ruiz", None).iter().map(|r| r.sentence(now)).collect();
    assert_eq!(why, ["You were asked to review it 14 days ago"]);

    // Approved, green, clean: nothing in the way.
    let mut ready = pull(132, ana(), ago(3));
    ready.reviewers.push(review(kenji(), ReviewStatus::Approved));
    ready.checks = vec![check("build", CheckState::Passed)];
    assert_eq!(stuck(&ready, "ana-ruiz", None), [Reason::Ready { unchecked: false }]);
    assert_eq!(next(&ready), Next::Merge);
    assert_eq!(review_state(&ready), ("Kenji approved".to_owned(), Tone::Good));

    ready.checks.clear();
    ready.checks_error = Some("Missing page".to_owned());
    assert_eq!(next(&ready), Next::Wait("Checks unavailable"));
    assert_eq!(stuck(&ready, "ana-ruiz", None), [Reason::ChecksUnavailable]);

    // Waiting on reviewers, still running, changes asked, a draft.
    let mut waiting = pull(140, ana(), ago(4));
    waiting.reviewers.push(asked(kenji(), ago(3)));
    waiting.checks = vec![check("build", CheckState::Pending)];
    let why: Vec<String> = stuck(&waiting, "ana-ruiz", None).iter().map(|r| r.sentence(now)).collect();
    assert_eq!(why, ["Waiting on Kenji's review for 3 days", "1 check is still running"]);
    assert_eq!(next(&waiting), Next::Wait("Checks running"));
    let mut changes = pull(127, ana(), ago(6));
    changes.reviewers.push(review(lea(), ReviewStatus::ChangesRequested));
    assert_eq!(stuck(&changes, "ana-ruiz", None), [Reason::ChangesAsked("Lea".to_owned())]);
    assert_eq!(
        (next(&changes), review_state(&changes).0.as_str()),
        (Next::Wait("Changes asked"), "Lea asked for changes")
    );
    let mut draft = pull(133, ana(), ago(1));
    draft.summary.state = PullState::Draft;
    assert_eq!(stuck(&draft, "ana-ruiz", None), [Reason::Draft]);
    assert_eq!(next(&draft), Next::Wait("Draft"));
}

/// Each thing GitHub says about whether it would merge, and what that makes of a pull request
/// Kenji approved: never "ready" but for the one that is.
#[test]
fn only_what_github_would_merge_is_ready() {
    let approved = || {
        let mut p = pull(132, ana(), ago(3));
        p.reviewers.push(review(kenji(), ReviewStatus::Approved));
        p.checks = vec![check("build", CheckState::Passed)];
        p
    };
    let says = |p: &Pull| {
        let why: Vec<String> = stuck(p, "ana-ruiz", None).iter().map(|r| r.sentence(at(NOW))).collect();
        (next(p), why.join("; "))
    };
    let ready = "Approved and every check passed: ready to merge";
    let unchecked = "Approved, and no checks have reported: ready to merge";
    assert_eq!(says(&approved()), (Next::Merge, ready.to_owned()));
    assert_eq!(says(&Pull { checks: vec![], ..approved() }), (Next::Merge, unchecked.to_owned()));
    let computing = "GitHub is still working out whether it can merge";
    for (merge_state, label, why) in [
        (MergeState::Unknown, "Checking", computing),
        (MergeState::Behind, "Behind its base", "It's behind main: update its branch before it can merge"),
        (MergeState::Blocked, "Blocked", "GitHub won't merge it yet: a rule of the repository isn't met"),
        (MergeState::Unstable, "Checks unsettled", "GitHub says a check hasn't passed. Refresh to see which."),
    ] {
        assert_eq!(says(&Pull { merge_state, ..approved() }), (Next::Wait(label), why.to_owned()));
    }
    let unknown = Pull { mergeable: Mergeable::Unknown, ..approved() };
    assert_eq!(says(&unknown), (Next::Wait("Checking"), computing.to_owned()));

    // An unanswered comment doesn't hide what GitHub holds it for: it may not be why.
    let mut blocked = Pull { merge_state: MergeState::Blocked, ..approved() };
    blocked.threads = vec![thread(false, Some(8), &[(kenji(), ago(0))])];
    assert!(says(&blocked).1.contains("GitHub won't merge it yet"));

    // The repository's decision counts for more than what the reviewers here say.
    let mut short = Pull { decision: Some(Decision::ReviewRequired), merge_state: MergeState::Blocked, ..approved() };
    let another = "It needs another approving review before it can merge";
    assert_eq!(says(&short), (Next::Wait("Review required"), another.to_owned()));
    assert_eq!(review_state(&short), ("Kenji approved, another review is required".to_owned(), Tone::Quiet));
    short.reviewers = vec![review(kenji(), ReviewStatus::Commented)];
    assert_eq!(says(&short).1, "It needs an approving review before it can merge");
    short.reviewers.clear();
    assert_eq!(
        (says(&short).1.as_str(), review_state(&short).0.as_str()),
        ("No one is asked to review it", "needs a review")
    );
    let hidden = Pull { decision: Some(Decision::ChangesRequested), ..approved() };
    assert_eq!(says(&hidden), (Next::Wait("Changes asked"), "Someone asked for changes".to_owned()));

    // Kenji approves and is asked again: where no rule says one is enough, that answer is
    // awaited.
    let mut again = approved();
    again.reviewers[0] = Reviewer { verdict: Some(Verdict::Approve), ..asked(kenji(), ago(1)) };
    assert_eq!(says(&again), (Next::Wait("In review"), "Waiting on Kenji's review for 1 day".to_owned()));
    again.decision = Some(Decision::Approved);
    assert_eq!((says(&again).0, review_state(&again).0.as_str()), (Next::Merge, "approved"));
}

/// Lea asked for changes, so no one else's answer moves it on: not Kenji's, not a team's.
#[test]
fn a_request_for_changes_stands_until_whoever_made_it_lifts_it() {
    let mut p = pull(127, ana(), ago(6));
    p.reviewers = vec![review(lea(), ReviewStatus::ChangesRequested), asked(kenji(), ago(3))];
    p.teams = vec![AskedTeam { name: Some("design".to_owned()), requested_at: Some(ago(2)) }];
    let why = |p: &Pull| -> Vec<String> { stuck(p, "ana-ruiz", None).iter().map(|r| r.sentence(at(NOW))).collect() };
    assert_eq!(why(&p), ["Lea asked for changes"]);
    p.reviewers[0] = Reviewer { verdict: Some(Verdict::RequestChanges), ..asked(lea(), ago(1)) };
    assert_eq!(why(&p), ["Lea asked for changes", "Waiting on Lea's review for 1 day"]);
    assert_eq!((next(&p), review_state(&p).0.as_str()), (Next::Wait("Changes asked"), "Lea asked for changes"));
    // Lifted, everyone asked counts again.
    p.reviewers.remove(0);
    assert_eq!(why(&p), ["Waiting on Kenji and the design team's review for 3 days"]);
    assert_eq!(review_state(&p).0, "waiting on Kenji and the design team");
}

#[test]
fn checks_list_failed_and_running_first_and_vanish_without_ci() {
    let mut p = pull(1, ana(), ago(1));
    assert_eq!(checks(&p), None, "a repository with no CI has no checks card");
    p.checks = vec![check("build", CheckState::Passed), check("lint", CheckState::Passed)];
    assert!(checks(&p).is_some_and(|c| c.all_passed() && c.passed == 2));
    p.checks.push(check("e2e", CheckState::Failed));
    p.checks.push(check("docs", CheckState::Pending));
    p.checks.push(check("test", CheckState::Failed));
    let c = checks(&p).unwrap_or_else(|| panic!("checks"));
    let order: Vec<&str> = c.rows.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(order, ["e2e", "docs", "test", "build", "lint"]);
    assert_eq!((c.failed, c.running, c.all_passed()), (2, 1, false));
}

/// What re-running a failed check does to what the inspector lists: the check, now running,
/// stays in its row, and the reasons above keep their length, so nothing moves under the
/// pointer that pressed its ↻ (where another ↻ would take the next click).
#[test]
fn a_check_run_again_keeps_its_place() {
    let mut p = pull(127, ana(), ago(6));
    p.checks = vec![
        check("build", CheckState::Failed),
        check("test", CheckState::Passed),
        check("lint", CheckState::Failed),
        check("e2e", CheckState::Failed),
    ];
    let rows = |p: &Pull| -> Vec<String> {
        checks(p).map(|c| c.rows.iter().map(|c| c.name.clone()).collect()).unwrap_or_default()
    };
    let why = |p: &Pull| -> Vec<String> { stuck(p, "ana-ruiz", None).iter().map(|r| r.sentence(at(NOW))).collect() };
    let (rows_before, why_before) = (rows(&p), why(&p));
    assert_eq!(why_before, ["3 checks are failing", "No one is asked to review it"]);
    p.checks[2].state = CheckState::Pending;
    assert_eq!(rows(&p), rows_before);
    assert_eq!(why(&p), ["2 checks are failing", "No one is asked to review it"]);
    // Once none fails, it says they're running, in a line of its own.
    p.checks[0].state = CheckState::Pending;
    p.checks[3].state = CheckState::Pending;
    assert_eq!(rows(&p), rows_before);
    assert_eq!(why(&p), ["No one is asked to review it", "3 checks are still running"]);
}

#[test]
fn a_check_is_called_by_its_name_unless_another_shares_it() {
    let job = |name: &str, workflow: &str, event: &str, id: &str| Check {
        workflow: Some(workflow.to_owned()),
        event: Some(event.to_owned()),
        job: Some(JobId(id.to_owned())),
        ..check(name, CheckState::Failed)
    };
    let all = [
        job("lint", "CI", "pull_request", "1"),
        job("build", "CI", "pull_request", "2"),
        job("build", "CI", "push", "3"),
        job("build", "Docs", "pull_request", "4"),
        job("test", "CI", "push", "5"),
        job("test", "CI", "push", "6"),
    ];
    let labels: Vec<String> = all.iter().map(|c| check_label(c, &all)).collect();
    assert_eq!(
        labels,
        [
            "lint",
            "CI / build (pull_request)",
            "CI / build (push)",
            "Docs / build",
            "CI / test (push) · job 5",
            "CI / test (push) · job 6",
        ]
    );
}

#[test]
fn a_pull_request_with_no_review_says_so() {
    let mut p = pull(122, lea(), ago(14));
    assert!(!reviewed(&p));
    // The author's own comments aren't a review.
    p.conversation.push(reviewed_at(lea(), ago(13)));
    assert!(!reviewed(&p));
    p.conversation.push(reviewed_at(kenji(), ago(12)));
    assert!(reviewed(&p));
}

#[test]
fn ages_are_bare_numbers_coloured_by_how_stale_they_are() {
    let now = at(NOW);
    let cases = [
        (at("2026-11-11T14:59:30Z"), "now", Staleness::Fresh),
        (at("2026-11-11T14:56:00Z"), "4m", Staleness::Fresh),
        (at("2026-11-11T10:00:00Z"), "5h", Staleness::Fresh),
        (ago(1), "1d", Staleness::Fresh),
        (ago(3), "3d", Staleness::Settled),
        (ago(6), "6d", Staleness::Aging),
        (ago(14), "14d", Staleness::Stale),
        (ago(23), "23d", Staleness::Stale),
    ];
    for (since, label, staleness) in cases {
        assert_eq!((age(since, now).as_str(), Staleness::of(since, now)), (label, staleness), "{since}");
    }
    assert_eq!(age(at("2026-11-12T00:00:00Z"), now), "now", "a skewed clock reads as now");
}
