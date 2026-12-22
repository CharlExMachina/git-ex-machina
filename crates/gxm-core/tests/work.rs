//! The work list against a world: atlas-web's worktrees and the world's GitHub, read as Ana,
//! then the provider writes the list offers (running failed checks again, merging) checked on
//! GitHub's side, and a review request coming back after new commits. Then stacked pull
//! requests in a busy repository, each read against its own base, past every first page GitHub
//! answers with, a pull request's checks included.

use std::sync::Arc;

use gxm_core::forge::model::{Check, CheckState, Pull, Submission, Verdict};
use gxm_core::forge::{self, Forge, ForgeError};
use gxm_core::remote::Remote;
use gxm_core::work::rules::{self, Next};
use gxm_core::work::{Item, Section, Work};
use gxm_world::fixtures::{ANA, KENJI, LEA};
use gxm_world::hub::{self, CheckData, Hub, Person, PullData, Reporter};
use gxm_world::{World, days, hours};

/// The world's GitHub, for studio's repository `name`.
fn github(w: &World, name: &str) -> Arc<dyn Forge> {
    let mut env = w.env().clone();
    env.forge.github_token = Some(hub::TOKEN.to_owned());
    let remote =
        Remote::parse(&format!("git@github.com:studio/{name}.git")).unwrap_or_else(|| panic!("the remote parses"));
    forge::connect(&env, &remote).unwrap_or_else(|e| panic!("{}", e.message()))
}

/// The list as `(section, what)`: `#122`, or a worktree's folder name.
fn rows(work: &Work) -> Vec<(Section, String)> {
    work.entries
        .iter()
        .map(|e| {
            let what = match &e.item {
                Item::Pull(n) => format!("#{n}"),
                Item::Worktree(p) => p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            };
            (e.section, what)
        })
        .collect()
}

#[test]
fn ana_reads_her_work_reruns_failed_checks_and_merges_what_is_ready() {
    let w = World::new();
    let m = gxm_world::fixtures::mockup(&w);
    let gh = github(&w, "atlas-web");
    let read = || Work::read(w.env(), &m.atlas_web, Some(&*gh)).unwrap_or_else(|e| panic!("read the work: {e}"));

    // Three sections, each oldest first; #129 merged, so it's nowhere.
    let work = read();
    let want = [
        (Section::Review, "#122"),
        (Section::Review, "#135"),
        (Section::Review, "#131"),
        (Section::Yours, "#118"),
        (Section::Yours, "#127"),
        (Section::Yours, "#132"),
        (Section::Yours, "#133"),
        (Section::Unproposed, "sidebar-badges"),
    ];
    assert_eq!(rows(&work), want.map(|(s, n)| (s, n.to_owned())));

    // Every checkout, the main one first, with its state.
    let states: Vec<(String, String)> =
        work.local.worktrees.iter().map(|w| (w.name.clone(), w.state(&work.local.base))).collect();
    assert_eq!(states[0], ("atlas-web".to_owned(), "±3 files uncommitted".to_owned()));
    assert!(states.contains(&("filter-count".to_owned(), "clean · 2 unpushed".to_owned())), "{states:?}");
    assert!(states.contains(&("sidebar-badges".to_owned(), "±7 files uncommitted".to_owned())), "{states:?}");

    // #118 conflicts in the file #129 changed and in three main changed without a pull request,
    // and says so with its other reasons.
    let p118 = work.pull(118).unwrap_or_else(|| panic!("#118 is open"));
    let conflict = work.conflict(118).unwrap_or_else(|| panic!("#118 conflicts"));
    let files = ["src/avatars/cache.rs", "src/sidebar.rs", "src/theme/brass.json", "src/theme/motion.rs"];
    assert_eq!((conflict.files.as_slice(), conflict.since), (&files.map(str::to_owned)[..], Some(129)));
    let now = w.env().now();
    let why: Vec<String> = rules::stuck(p118, "ana-ruiz", Some(conflict)).iter().map(|r| r.sentence(now)).collect();
    assert_eq!(
        why,
        [
            "Conflicts with main in src/avatars/cache.rs and 3 more files, since #129 landed",
            "2 checks are failing",
            "You haven't answered 2 of Kenji's comments in 19 days",
        ]
    );
    assert_eq!(rules::next(p118), Next::ResolveConflicts);
    assert_eq!(rules::next(work.pull(132).unwrap_or_else(|| panic!("#132"))), Next::Merge);

    // One failed check runs again: GitHub queues it, and the pull request shows it running.
    let safari = p118.checks.iter().find(|c| c.name == "e2e / safari").unwrap_or_else(|| panic!("safari"));
    gh.rerun_check(safari.rerunnable().unwrap()).unwrap_or_else(|e| panic!("rerun safari: {e}"));
    assert_eq!(Hub::of(&w).reruns("studio", "atlas-web", 118), ["e2e / safari"]);
    let p118 = gh.pull(118).unwrap_or_else(|e| panic!("read #118: {e}"));
    let state = |name: &str| p118.checks.iter().find(|c| c.name == name).map(|c| c.state);
    assert_eq!((state("e2e / safari"), state("e2e / firefox")), (Some(CheckState::Pending), Some(CheckState::Failed)));
    // Then the rest of the failed ones, and only those.
    gh.rerun_failed(&p118).unwrap_or_else(|e| panic!("rerun the failed checks: {e}"));
    assert_eq!(Hub::of(&w).reruns("studio", "atlas-web", 118), ["e2e / safari", "e2e / firefox"]);

    // #132 is approved and green: merging it lands on GitHub, and it leaves the list.
    let p132 = gh.pull(132).unwrap_or_else(|e| panic!("read #132: {e}"));
    gh.squash_merge(&p132, "Group the toolbar's sync buttons (#132)").unwrap_or_else(|e| panic!("merge #132: {e}"));
    assert!(Hub::of(&w).merged("studio", "atlas-web", 132).is_some(), "#132 merged on GitHub");
    assert!(!rows(&read()).contains(&(Section::Yours, "#132".to_owned())));

    // Ana reviews #122: it stops waiting on her.
    let p122 = gh.pull(122).unwrap_or_else(|e| panic!("read #122: {e}"));
    let review =
        Submission { verdict: Verdict::Comment, body: "Looks right.".to_owned(), comments: vec![], replies: vec![] };
    gh.submit(&p122, &review).unwrap_or_else(|e| panic!("review #122: {e}"));
    assert!(!rows(&read()).contains(&(Section::Review, "#122".to_owned())));
    // Asked again with nothing new to see, it stays away.
    Hub::of(&w).request_review("studio", "atlas-web", 122, hub::ANA, now);
    assert!(!rows(&read()).contains(&(Section::Review, "#122".to_owned())));
    // Lea pushes an earlier commit after the review. Its date predates Ana's review.
    let later = now + jiff::SignedDuration::from_hours(1);
    let wt = w.root().join("lea-split");
    let atlas = w.open(&m.atlas_web);
    atlas.git(&["worktree", "add", "--quiet", "--detach", &wt.display().to_string(), "origin/feat/split-memory"]);
    let lea = w.open(&wt);
    let pushed = lea.commit(gxm_world::fixtures::LEA, w.ago(hours(2)), "Keep widths per display", &["src/split.rs"]);
    lea.git(&["push", "--quiet", "origin", "HEAD:refs/heads/feat/split-memory"]);
    Hub::of(&w).moved("studio", "atlas-web", 122, &pushed);
    Hub::of(&w).request_review("studio", "atlas-web", 122, hub::ANA, later);
    let work = read();
    let back = work.entries.iter().find(|e| e.item == Item::Pull(122)).unwrap_or_else(|| panic!("#122 is back"));
    assert_eq!((back.section, back.since), (Section::Review, later));
}

#[test]
fn ana_reads_stacked_pull_requests_against_their_own_bases_past_githubs_first_page() {
    let w = World::new();
    let r = w.repo("github.com", "studio", "calc");
    let at = |h| w.ago(hours(h));
    // A name with a space, an accent and brackets: git quotes it unless asked not to, and reads
    // it as a pattern unless told it's a path.
    const GUIDE: &str = "docs/guía [v2].md";
    r.commit(ANA, at(200), "Start the calculator", &["src/lexer.rs", GUIDE]);
    r.push("main");
    let main = r.head();
    // Kenji's #201, pushed from a detached checkout: Ana's copy has it only as origin/feat/tokens.
    r.git(&["checkout", "--quiet", "--detach"]);
    r.commit(KENJI, at(150), "Read number tokens", &["src/lexer.rs"]);
    r.git(&["push", "--quiet", "origin", "HEAD:refs/heads/feat/tokens"]);
    // Ana's #202, stacked on it.
    r.git(&["checkout", "--quiet", "-b", "feat/parse", "origin/feat/tokens"]);
    let parse = r.commit(ANA, at(100), "Parse sums", &["src/parser.rs", "src/lexer.rs"]);
    r.push("feat/parse");
    // Since then, pushed from Kenji's machine so Ana hasn't fetched them: his #203 lands on
    // feat/tokens, at the end of src/lexer.rs where #202 adds too, and he cuts a release branch.
    let remote = w.remote("github.com", "studio", "calc").display().to_string();
    r.git(&["checkout", "--quiet", "--detach", "origin/feat/tokens"]);
    let spans = r.commit(KENJI, at(60), "Track token spans", &["src/lexer.rs"]);
    r.git(&["push", "--quiet", &remote, "HEAD:refs/heads/feat/tokens"]);
    r.checkout(&main);
    let cut = r.commit(KENJI, at(40), "Cut 2.0", &["CHANGES.md"]);
    // On it, Lea's #207 lands as a merge commit, at the end of the guide where Ana's #204 adds
    // too. Then her #208 adds a file whose name the guide's matches as a pattern.
    let table = r.commit(LEA, at(39), "Fix the guide's table", &[GUIDE]);
    r.checkout(&cut);
    let table_merged = r.merge(LEA, at(38), &table, "Merge pull request #207");
    let notes = r.commit(LEA, at(37), "Add version notes", &["docs/guía v.md"]);
    r.git(&["push", "--quiet", &remote, "HEAD:refs/heads/release/2.0"]);
    // Lea's tidy-ups land on main from her machine.
    r.git(&["checkout", "--quiet", "--detach", &main]);
    r.commit(LEA, at(25), "Tidy the notes", &["docs/notes.md"]);
    let tidied = r.commit(LEA, at(24), "Tidy the notes again", &["docs/notes.md"]);
    r.git(&["push", "--quiet", &remote, "HEAD:refs/heads/main"]);
    // Ana's #204 goes into the release branch.
    r.git(&["checkout", "--quiet", "-b", "fix/escape", &main]);
    let escape = r.commit(ANA, at(30), "Escape pipes in the guide", &[GUIDE]);
    r.push("fix/escape");
    // Her worktrees: #202's, the one #150 came from two months ago, and a spike with no PR.
    let worktree = |name: &str, args: &[&str]| {
        let path = w.root().join(name).display().to_string();
        r.git(&[&["worktree", "add", "--quiet", &path][..], args].concat());
    };
    worktree("parse", &["feat/parse"]);
    // A push without -u leaves a new stacked branch tracking its parent.
    w.git(&w.root().join("parse"), &["branch", "--set-upstream-to=origin/feat/tokens"]);
    worktree("grammar", &["-b", "docs/grammar", &main]);
    worktree("precedence", &["-b", "spike/precedence", &main]);

    // GitHub Actions runs CI, E2E, Docs, Deploy and Nightly. Two of them have a job called
    // build, and an app that isn't GitHub Actions reports a check called deploy too.
    let (ci, e2e, docs, deploy, nightly) = ((0, "CI"), (1, "E2E"), (2, "Docs"), (3, "Deploy"), (4, "Nightly"));
    let check = |name: &str, passed: bool, (workflow, workflow_name): (u32, &'static str), reporter| CheckData {
        name: name.to_owned(),
        passed,
        title: if passed { String::new() } else { "1 test failed".to_owned() },
        seconds: 60,
        queued: false,
        workflow,
        workflow_name,
        event: "pull_request",
        reporter,
    };
    let failed = |name: &str, workflow| check(name, false, workflow, Reporter::Actions);
    let pull = |number, title: &str, author: Person, head: &str, head_sha: &str, base: &str, created| PullData {
        number,
        title: title.to_owned(),
        body: String::new(),
        merged: false,
        draft: false,
        author,
        fork_owner: None,
        head_ref: head.to_owned(),
        head_sha: head_sha.to_owned(),
        base_ref: base.to_owned(),
        merge_commit: None,
        created,
        commits: 1,
        requested: Vec::new(),
        reviews: Vec::new(),
        comments: Vec::new(),
        threads: Vec::new(),
        checks: Vec::new(),
    };
    let add = |p: PullData| Hub::of(&w).add_pull("studio", "calc", p);
    // Thirty older pull requests that don't involve Ana fill GitHub's first page.
    for n in 1..=30 {
        add(pull(n, &format!("Chore {n}"), hub::LEA, &format!("chore/{n}"), &main, "main", w.ago(days(60 - n as i64))));
    }
    let merged = |p: PullData, commit: &str| PullData { merged: true, merge_commit: Some(commit.to_owned()), ..p };
    // The first page of proposals under this name belongs entirely to forks.
    for n in 101..=120 {
        let fork = PullData {
            fork_owner: Some("lea"),
            ..pull(n, "Forked grammar", hub::LEA, "docs/grammar", &main, "main", at(1520))
        };
        add(merged(fork, &main));
    }
    add(merged(pull(150, "Document the grammar", hub::ANA, "docs/grammar", &main, "main", at(1500)), &main));
    add(pull(201, "Read number tokens", hub::KENJI, "feat/tokens", &spans, "main", at(150)));
    // Its failed checks are jobs of three workflow runs, the first run's on either side. Past
    // GitHub's first hundred checks, a second CI build fails, and so do a job GitHub's answer
    // gives no id, the app's deploy and a commit status.
    let mut checks = vec![
        failed("lint", ci),
        failed("e2e", e2e),
        failed("test", ci),
        failed("build", ci),
        failed("build", docs),
        check("deploy", true, deploy, Reporter::Actions),
    ];
    checks.extend((1..=119).map(|n| check(&format!("shard {n}"), true, ci, Reporter::Actions)));
    checks.extend([
        failed("build", ci),
        check("flaky", false, nightly, Reporter::ActionsUnnumbered),
        check("deploy", false, ci, Reporter::App),
        check("ci/legacy", false, ci, Reporter::Status),
    ]);
    let (first_build, late_build) = (hub::job_id(202, 3), hub::job_id(202, 125));
    add(PullData { checks, ..pull(202, "Parse sums", hub::ANA, "feat/parse", &parse, "feat/tokens", at(100)) });
    add(merged(pull(203, "Track token spans", hub::KENJI, "kenji/spans", &spans, "feat/tokens", at(60)), &spans));
    add(pull(204, "Escape pipes in the guide", hub::ANA, "fix/escape", &escape, "release/2.0", at(30)));
    let table_pull = pull(207, "Fix the guide's table", hub::LEA, "lea/table", &table, "release/2.0", at(39));
    add(merged(table_pull, &table_merged));
    add(merged(pull(208, "Add version notes", hub::LEA, "lea/notes", &notes, "release/2.0", at(37)), &notes));
    // A fork has a branch called spike/precedence too. It cannot claim Ana's checkout.
    // Her review of the current commit is beyond the first page of reviews.
    let reviews = (0..=100)
        .map(|n| hub::ReviewData {
            id: format!("review-{n}"),
            author: if n == 100 { hub::ANA } else { hub::KENJI },
            verdict: Some(hub::Verdict::Comment),
            body: format!("Note {n}"),
            at: at(20),
            commit: Some(main.clone()),
            sent: vec![],
        })
        .collect();
    add(PullData {
        fork_owner: Some("lea"),
        reviews,
        requested: vec![hub::Request { person: hub::ANA, at: at(12) }],
        ..pull(205, "Try another parser", hub::LEA, "spike/precedence", &main, "main", at(28))
    });
    // Since #203, more pull requests merged than the thirty GitHub lists first.
    for n in 1..=31 {
        add(merged(
            pull(300 + n, &format!("Tidy {n}"), hub::LEA, &format!("tidy/{n}"), &tidied, "main", at(23)),
            &tidied,
        ));
    }

    let gh = github(&w, "calc");
    let read = || Work::read(w.env(), r.path(), Some(&*gh)).unwrap_or_else(|e| panic!("read the work: {e}"));
    let conflict = |work: &Work, n| work.conflict(n).map(|c| c.sentence()).unwrap_or_else(|| panic!("#{n} conflicts"));
    let stats = |work: &Work, n| work.open.as_ref().and_then(|o| o.stats.get(&n).copied());
    let work = read();
    // Every open pull request, past the first page; Ana's own two in her section, and the one
    // worktree no pull request came from, however long ago that pull request merged.
    assert_eq!(work.open.as_ref().map(|o| o.pulls.len()), Some(34));
    let fork = work.pull(205).unwrap();
    assert_eq!(rules::asked_since(fork, "ana-ruiz"), None, "already reviewed this commit");
    assert_eq!(fork.summary.branch_label(), "lea/calc:spike/precedence");
    assert!(work.checkout(fork).is_none(), "a fork borrowed a local branch");
    assert_eq!(
        rows(&work),
        [
            (Section::Yours, "#202".to_owned()),
            (Section::Yours, "#204".to_owned()),
            (Section::Unproposed, "precedence".to_owned())
        ]
    );
    // #202 is sized against feat/tokens, its own base, so only its own lines count; #201 against
    // main. GitHub says #202 conflicts, which Ana's copy of feat/tokens, from before #203, can't
    // show: it says so without detail.
    assert_eq!((stats(&work, 202), stats(&work, 201)), (Some((2, 0)), Some((2, 0))));
    assert_eq!(conflict(&work, 202), "Conflicts with feat/tokens");
    // #204's base isn't here at all: no sizes, and GitHub's word on its conflict.
    assert_eq!((stats(&work, 204), conflict(&work, 204)), (None, "Conflicts with release/2.0".to_owned()));

    // #202's worktree is as far along as Ana's copy of feat/tokens.
    let tile = |work: &Work, n| {
        let p = work.pull(n).unwrap_or_else(|| panic!("#{n} is open"));
        work.checkout(p).map(|(w, state)| format!("{} ({state})", w.name))
    };
    let parse = work.checkout(work.pull(202).unwrap()).unwrap().0;
    assert_eq!(work.push_target(202).unwrap().remote_branch, "feat/parse");
    assert_eq!(parse.tone(false), rules::Tone::Good, "nothing missing from the PR head");
    assert_eq!(tile(&work, 202).as_deref(), Some("parse (clean · up to date)"));
    // And each checkout knows its pull request: the spike's branch name is only a fork's.
    let pull_of = |work: &Work, folder: &str| {
        let checkout = work.local.worktrees.iter().find(|w| w.name == folder);
        checkout.and_then(|w| work.for_checkout(w)).map(|p| p.summary.number)
    };
    assert_eq!((pull_of(&work, "parse"), pull_of(&work, "precedence")), (Some(202), None));

    // A fork checkout can use gh's direct URL or a named remote. A name on another host
    // doesn't identify the same repository.
    let spike = w.root().join("precedence");
    let track = |remote| {
        w.git(&spike, &["config", "branch.spike/precedence.remote", remote]);
        w.git(&spike, &["config", "branch.spike/precedence.merge", "refs/heads/spike/precedence"]);
        read()
    };
    let elsewhere = track("git@elsewhere.test:lea/calc.git");
    assert_eq!(pull_of(&elsewhere, "precedence"), None);
    assert!(rows(&elsewhere).contains(&(Section::Local, "precedence".to_owned())));
    w.git(&spike, &["config", "url.git@github.com:.insteadOf", "gh:"]);
    w.git(&spike, &["remote", "add", "alias", "gh:lea/calc.git"]);
    assert_eq!(pull_of(&track("alias"), "precedence"), Some(205));
    let from_url = track("https://github.com/lea/calc.git");
    assert_eq!(pull_of(&from_url, "precedence"), Some(205));
    assert!(!rows(&from_url).contains(&(Section::Unproposed, "precedence".to_owned())));
    w.git(&spike, &["remote", "add", "lea", "git@github.com:lea/calc.git"]);
    let from_remote = track("lea");
    assert_eq!(pull_of(&from_remote, "precedence"), Some(205));
    assert!(from_remote.push_target(205).is_err(), "a fork must never be pushed to origin");
    w.git(&spike, &["config", "branch.spike/precedence.remote", "origin"]);
    w.git(&spike, &["config", "branch.spike/precedence.merge", "refs/pull/205/head"]);
    assert_eq!(pull_of(&read(), "precedence"), Some(205));
    w.git(&spike, &["config", "--unset", "branch.spike/precedence.remote"]);
    w.git(&spike, &["config", "--unset", "branch.spike/precedence.merge"]);

    // Every one of #202's 129 checks is read, past GitHub's first hundred. Each failed one is
    // called by what tells it apart, the two CI builds by their 12-digit job ids.
    let p202 = work.pull(202).unwrap_or_else(|| panic!("#202 is open"));
    let counted = rules::checks(p202).map(|c| (c.passed, c.failed));
    assert_eq!((p202.checks.len(), counted), (129, Some((120, 9))));
    let failing: Vec<String> = p202.failing().map(|c| rules::check_label(c, &p202.checks)).collect();
    let [first_label, late_label] = [first_build, late_build].map(|id| format!("CI / build (pull_request) · job {id}"));
    let want: [&str; 9] =
        ["lint", "e2e", "test", &first_label, "Docs / build", &late_label, "flaky", "deploy", "ci/legacy"];
    assert_eq!(failing, want);
    assert_eq!(late_build.to_string().len(), 12, "a job id as long as GitHub's are");

    // Once Ana fetches, both say where, and since which merge into its base: #202's though more
    // than a page of others merged since, and #204's in the file named as written, by the merge
    // on release/2.0's own line, not the note whose name matches the guide's as a pattern.
    r.git(&["fetch", "--quiet", "origin"]);
    let work = read();
    assert_eq!(conflict(&work, 202), "Conflicts with feat/tokens in src/lexer.rs, since #203 landed");
    // #202's worktree is behind feat/tokens, the base it names, by #203; main moved on too.
    let parse = work.checkout(work.pull(202).unwrap()).unwrap().0;
    assert_eq!(work.push_target(202).unwrap().remote_branch, "feat/parse");
    assert_eq!(parse.tone(false), rules::Tone::Good, "nothing missing from the PR head");
    assert_eq!(tile(&work, 202).as_deref(), Some("parse (clean · 1 behind feat/tokens)"));
    assert_eq!(
        (stats(&work, 204), conflict(&work, 204)),
        (Some((1, 0)), "Conflicts with release/2.0 in docs/guía [v2].md, since #207 landed".to_owned())
    );

    // The late build runs again by its own id, not by its namesake's on the first page. A job
    // GitHub gives no id, an app's check and a commit status can't run alone, so there's nothing
    // to ask for.
    let labelled = |p: &'_ Pull, label: &str| -> Check {
        let found = p.checks.iter().find(|c| rules::check_label(c, &p.checks) == label);
        found.cloned().unwrap_or_else(|| panic!("#{} has no check {label}", p.summary.number))
    };
    let p202 = gh.pull(202).unwrap_or_else(|e| panic!("read #202: {e}"));
    for label in ["flaky", "deploy", "ci/legacy"] {
        assert_eq!(labelled(&p202, label).rerunnable(), None, "{label} isn't a job it can run alone");
    }
    let late = labelled(&p202, &late_label);
    gh.rerun_check(late.rerunnable().unwrap()).unwrap_or_else(|e| panic!("rerun the late build: {e}"));
    let p202 = gh.pull(202).unwrap_or_else(|e| panic!("read #202: {e}"));
    let state = |label: &str| labelled(&p202, label).state;
    assert_eq!((state(&late_label), state(&first_label)), (CheckState::Pending, CheckState::Failed));

    assert_eq!(labelled(&p202, &late_label).rerunnable(), None, "already running");
    let mut partial = p202.clone();
    partial.checks_error = Some("unavailable".into());
    let error = gh.rerun_failed(&partial).unwrap_err().to_string();
    assert!(error.contains("Refresh"), "{error}");
    assert_eq!(Hub::of(&w).actions_asked("studio", "calc"), [format!("jobs/{late_build}")]);

    // Re-running #202's failed checks asks each workflow run once, for its own failed jobs, and
    // never the app's check.
    // The first run has disappeared on GitHub. The others must still be asked.
    let mut stale = p202.clone();
    let mut gone = labelled(&p202, "lint");
    gone.run = Some("123456".to_owned());
    stale.checks.insert(0, gone);
    let err = gh.rerun_failed(&stale).err().unwrap_or_else(|| panic!("a missing run was reported as queued"));
    let runs = [ci, e2e, docs, nightly].map(|(n, _)| format!("runs/{}", hub::run_id(202, n)));
    assert_eq!(
        Hub::of(&w).actions_asked("studio", "calc"),
        [&[format!("jobs/{late_build}"), "runs/123456".to_owned()][..], &runs].concat()
    );
    let message = err.to_string();
    assert!(message.contains("123456") && message.contains("4 of 5"), "{message}");
    assert_eq!(Hub::of(&w).reruns("studio", "calc", 202), ["build", "lint", "test", "build", "e2e", "build", "flaky"]);

    // A GitHub that answers the next page of checks with the cursor it was asked with: reading
    // stops with an error, rather than going round forever.
    Hub::of(&w).loop_check_pages("studio", "calc", 202);
    assert!(matches!(gh.pull(202), Err(ForgeError::Parse(_))), "a looping cursor ends the read");
    // Losing part of a PR's checks doesn't hide other PRs or turn a partial page green.
    let incomplete = read();
    assert_eq!(incomplete.local.worktrees, work.local.worktrees);
    assert_eq!(incomplete.pull(201), work.pull(201));
    let pr = incomplete.pull(202).unwrap_or_else(|| panic!("still show #202"));
    assert!(pr.checks.is_empty());
    assert!(
        rules::stuck(pr, "ana-ruiz", None).iter().any(|r| r.sentence(w.env().now()).contains("checks unavailable"))
    );
    assert!(gh.squash_merge(pr, "incomplete").is_err());

    // The parent of the stack is checked out under an alias at the PR head.
    worktree("tokens", &["-b", "local-tokens", "origin/feat/tokens"]);
    let with_parent = read();
    assert_eq!(with_parent.push_target(201).unwrap().local_branch, "local-tokens");
    assert_eq!(with_parent.push_target(202).unwrap().local_branch, "feat/parse");
}

#[test]
fn a_renamed_local_branch_still_belongs_to_the_pull_request_it_tracks() {
    let w = World::new();
    let m = gxm_world::fixtures::mockup(&w);
    let gh = github(&w, "atlas-web");
    let read = || Work::read(w.env(), &m.atlas_web, Some(&*gh)).unwrap_or_else(|e| panic!("read: {e}"));
    let place = gxm_world::fixtures::worktrees_dir(&w).join("avatar-loading");
    w.git(&place, &["branch", "-m", "my-fix"]);
    let work = read();
    let pull = work.pull(118).unwrap_or_else(|| panic!("#118"));
    let (checkout, state) = work.checkout(pull).unwrap_or_else(|| panic!("find the renamed checkout by upstream"));
    assert_eq!(checkout.path, place);
    assert_eq!(checkout.branch.as_deref(), Some("my-fix"));
    let target = work.push_target(118).unwrap();
    assert_eq!(target.checkout.path, place);
    assert_eq!((target.local_branch, target.remote_branch), ("my-fix", "perf/avatar-loading"));
    assert_eq!(target.head, pull.summary.head_sha);
    assert!(state.contains("behind main"), "{state}");
    assert_eq!(work.for_checkout(checkout), Some(pull));
    assert!(!work.entries.iter().any(|e| e.item == Item::Worktree(place.clone())));

    w.git(&place, &["config", "branch.my-fix.merge", "refs/pull/118/head"]);
    assert!(read().push_target(118).is_err());
    w.git(&place, &["config", "branch.my-fix.merge", "refs/heads/perf/avatar-loading"]);
    // A second checkout tracking that remote branch gives us no unique destination for an edit.
    let other = w.root().join("other-copy");
    w.git(&place, &["worktree", "add", "-b", "copy", &other.display().to_string(), "origin/perf/avatar-loading"]);
    let work = read();
    assert!(work.push_target(118).is_err());
    assert!(work.checkout(work.pull(118).unwrap_or_else(|| panic!("#118"))).is_none());

    w.git(&place, &["worktree", "remove", &other.display().to_string()]);
    w.git(&place, &["commit", "--allow-empty", "-m", "private"]);
    assert!(read().push_target(118).is_err());
}

#[test]
fn tags_named_after_the_base_cannot_change_the_worktree_state() {
    let w = World::new();
    let r = w.repo("github.com", "studio", "calc");
    let old = r.commit(ANA, w.ago(hours(2)), "Start the calculator", &["a"]);
    r.commit(ANA, w.ago(hours(1)), "Add sums", &["b"]);
    r.push("main");
    r.git(&["remote", "set-head", "origin", "main"]);
    let clean = || {
        let work = Work::read(w.env(), r.path(), None).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(work.local.base, "main");
        assert_eq!(work.local.worktrees[0].subject, None, "main has no extra commit");
    };
    r.git(&["tag", "origin/main", &old]);
    clean();
    r.git(&["remote", "set-head", "origin", "-d"]);
    clean();
    r.git(&["remote", "remove", "origin"]);
    r.git(&["tag", "main", &old]);
    clean();
}

#[test]
fn a_checkout_started_from_a_pr_branch_does_not_borrow_its_pull_request() {
    let w = World::new();
    let m = gxm_world::fixtures::mockup(&w);
    let gh = github(&w, "atlas-web");
    let read = || Work::read(w.env(), &m.atlas_web, Some(&*gh)).unwrap_or_else(|e| panic!("{e}"));
    let child = w.root().join("child");
    w.git(
        &m.atlas_web,
        &["worktree", "add", "-b", "new-work", &child.display().to_string(), "origin/perf/avatar-loading"],
    );
    let work = read();
    let parent = work.pull(118).unwrap();
    let (checkout, _) = work.checkout(parent).unwrap();
    assert_eq!(checkout.branch.as_deref(), Some("perf/avatar-loading"));
    assert!(work.entries.iter().any(|entry| entry.item == Item::Worktree(child.clone())));
    let other = work.local.worktrees.iter().find(|w| w.path == child).unwrap();
    assert!(work.for_checkout(other).is_none());
    let place = checkout.path.clone();
    w.git(&place, &["branch", "--set-upstream-to=origin/main"]);
    assert_eq!(read().checkout(parent).unwrap().0.path, place);
    w.git(&place, &["branch", "--set-upstream-to=main"]);
    assert_eq!(read().checkout(parent).unwrap().0.path, place);

    // A new commit belongs to the child even after the parent checkout goes away.
    w.git(&m.atlas_web, &["worktree", "remove", &place.display().to_string()]);
    w.git(&child, &["commit", "--allow-empty", "-m", "Keep working on the follow-up"]);
    let check_child = || {
        let work = read();
        assert!(work.checkout(parent).is_none());
        assert!(work.push_target(118).is_err());
        assert!(rows(&work).contains(&(Section::Unproposed, "child".to_owned())));
    };
    check_child();
    w.git(&child, &["push", "origin", "new-work"]);
    check_child();
}

#[test]
fn checkouts_keep_spaces_accents_and_line_breaks_in_their_names() {
    let w = World::new();
    let r = w.repo("github.com", "studio", "paths");
    r.commit(ANA, w.ago(days(3)), "Start", &["README.md"]);
    r.push("main");
    let folder = w.root().join("Mi proyecto [guía]\nsegunda línea");
    r.git(&["worktree", "add", "-b", "new", &folder.display().to_string(), "origin/main"]);
    let work = Work::read(w.env(), r.path(), None).unwrap();
    let checkout = work.local.worktrees.iter().find(|w| w.path == folder).unwrap();
    assert_eq!(checkout.branch.as_deref(), Some("new"));
}
