//! The work list's checkouts, as people really leave them: on a drive that isn't plugged in, linked
//! to a bare repository, in the middle of a rebase, pushing to a fork, or read by an older git. One
//! odd checkout never hides the rest, and nothing here deletes or pushes what it can't be sure of.

use std::path::Path;
use std::sync::Arc;

use gxm_core::env::Env;
use gxm_core::forge::{self, Forge};
use gxm_core::remote::Remote;
use gxm_core::tidy::{self, LocalCopy};
use gxm_core::work::{Item, Local, Section, Tracking, Work, Worktree};
use gxm_world::fixtures::ANA;
use gxm_world::hub::{self, PullData};
use gxm_world::{RepoBuilder, World, days, hours};

/// The world's GitHub, for studio's repository calc.
fn github(w: &World) -> Arc<dyn Forge> {
    let mut env = w.env().clone();
    env.forge.github_token = Some(hub::TOKEN.to_owned());
    let remote = Remote::parse("git@github.com:studio/calc.git").unwrap_or_else(|| panic!("studio's remote"));
    forge::connect(&env, &remote).unwrap_or_else(|e| panic!("{}", e.message()))
}

fn read(env: &Env, repo: &Path, forge: &dyn Forge) -> Work {
    Work::read(env, repo, Some(forge)).unwrap_or_else(|e| panic!("read the work: {e}"))
}

/// The checkout in folder `name`.
fn at<'w>(work: &'w Work, name: &str) -> &'w Worktree {
    work.local.worktrees.iter().find(|w| w.name == name).unwrap_or_else(|| panic!("no checkout {name}"))
}

/// The number of the pull request the checkout in folder `name` is for.
fn pull_of(work: &Work, name: &str) -> Option<u64> {
    work.for_checkout(at(work, name)).map(|p| p.summary.number)
}

/// studio/calc with one commit on main, pushed.
fn calc(w: &World) -> RepoBuilder<'_> {
    let r = w.repo("github.com", "studio", "calc");
    r.commit(ANA, w.ago(days(9)), "Start the calculator", &["a"]);
    r.push("main");
    r
}

/// A worktree of `r` in the world's root, on a new branch of the same name with a commit pushed to
/// origin, `file` changed in it.
fn pushed<'w>(w: &'w World, r: &RepoBuilder<'_>, name: &str, file: &str) -> RepoBuilder<'w> {
    let path = w.root().join(name);
    r.git(&["worktree", "add", "--quiet", "-b", name, &path.display().to_string(), "main"]);
    let wt = w.open(&path);
    wt.commit(ANA, w.ago(days(3)), &format!("Work on {name}"), &[file]);
    wt.push(name);
    wt
}

/// Runs a git command that stops for the person, as a rebase does at a conflict.
fn stops(w: &World, dir: &Path, args: &[&str]) {
    let out = gxm_core::git::command(w.env(), dir, args).output().unwrap_or_else(|e| panic!("git {args:?}: {e}"));
    assert!(!out.status.success(), "git {args:?} was meant to stop");
}

#[test]
fn a_checkout_on_an_unplugged_drive_is_listed_as_unavailable_and_the_rest_read_on() {
    let w = World::new();
    let r = calc(&w);
    let usb = pushed(&w, &r, "usb", "b");
    pushed(&w, &r, "here", "c");
    w.hub().add_pull("studio", "calc", PullData::new(1, hub::ANA, "usb", &usb.head(), w.ago(days(2))));
    r.git(&["worktree", "lock", "--reason", "on the \"red\" drive\nask Lea", &usb.path().display().to_string()]);
    std::fs::remove_dir_all(usb.path()).unwrap();
    let gh = github(&w);
    let check = || {
        let work = read(w.env(), r.path(), &*gh);
        assert_eq!(at(&work, "here").state("main"), "clean · up to date");
        assert_eq!(
            at(&work, "usb").state("main"),
            "unavailable · its folder isn't there (locked: on the \"red\" drive ask Lea)"
        );
        // It's still what #1 is checked out in, but nothing can be written there.
        assert_eq!(pull_of(&work, "usb"), Some(1));
        assert!(work.push_target(1).is_err());
        assert!(work.entries.iter().any(|e| e.item == Item::Worktree(w.root().join("here"))));
        assert!(!work.entries.iter().any(|e| e.item == Item::Worktree(w.root().join("usb"))));
    };
    check();
    // A drive's empty mount point is there, but it isn't a checkout. Were it inside another one,
    // git would read that one instead.
    std::fs::create_dir(usb.path()).unwrap();
    w.git(w.root(), &["init", "--quiet"]);
    let empty = read(w.env(), r.path(), &*gh);
    let state = at(&empty, "usb").state("main");
    assert!(state.starts_with("unavailable · its folder has no checkout in it (locked: "), "{state}");
    // One git won't read says what git said.
    std::fs::write(usb.path().join(".git"), "gitdir: /nowhere/calc\n").unwrap();
    let moved = read(w.env(), r.path(), &*gh);
    let state = at(&moved, "usb").state("main");
    // The words are those of the git installed: "not a git repository", or, since 2.56, "gitfile
    // does not point to a valid repository".
    assert!(state.starts_with("unavailable · git can't read it: fatal: "), "{state}");
    assert!(state.contains(" repository: ") && state.ends_with("(locked: on the \"red\" drive ask Lea)"), "{state}");
}

#[test]
fn a_bare_repository_has_no_main_checkout() {
    let w = World::new();
    calc(&w);
    let bare = w.root().join("bare");
    w.git(w.root(), &["clone", "--quiet", "--bare", "git@github.com:studio/calc.git", &bare.display().to_string()]);
    for name in ["one", "two"] {
        let path = w.root().join(name);
        w.git(&bare, &["worktree", "add", "--quiet", "-b", name, &path.display().to_string()]);
        w.open(&path).commit(ANA, w.ago(hours(5)), name, &["b"]);
    }
    let work = read(w.env(), &w.root().join("one"), &*github(&w));
    let list: Vec<(&str, bool)> = work.local.worktrees.iter().map(|w| (w.name.as_str(), w.main)).collect();
    assert_eq!(list, [("one", false), ("two", false)]);
    assert_eq!(work.count(Section::Unproposed), 2, "both wait for a pull request");
}

#[test]
fn a_checkout_in_the_middle_of_a_rebase_or_a_bisect_keeps_its_branch_and_pull_request() {
    let w = World::new();
    let r = calc(&w);
    let feat = pushed(&w, &r, "feat", "a");
    w.hub().add_pull("studio", "calc", PullData::new(1, hub::ANA, "feat", &feat.head(), w.ago(days(2))));
    r.commit(ANA, w.ago(days(1)), "Change the same line", &["a"]);
    r.push("main");
    let gh = github(&w);
    let head = feat.head();
    for backend in ["--merge", "--apply"] {
        stops(&w, feat.path(), &["rebase", backend, "main"]);
        let work = read(w.env(), r.path(), &*gh);
        let wt = at(&work, "feat");
        assert_eq!((wt.branch.as_deref(), pull_of(&work, "feat")), (Some("feat"), Some(1)), "{backend}");
        assert_eq!(wt.state("main"), "rebasing · 1 conflicted file", "{backend}");
        assert!(work.push_target(1).is_err(), "{backend}: a commit here wouldn't be on the branch");
        assert!(work.entries.iter().all(|e| !matches!(e.item, Item::Worktree(_))), "{backend}: it has its PR");
        feat.git(&["rebase", "--abort"]);
    }
    // Stopped at the pull request's own commit, HEAD matches it but still isn't the branch.
    feat.git(&["bisect", "start"]);
    feat.git(&["checkout", "--quiet", "--detach"]);
    let work = read(w.env(), r.path(), &*gh);
    let wt = at(&work, "feat");
    assert_eq!((wt.head.as_deref(), pull_of(&work, "feat")), (Some(head.as_str()), Some(1)));
    assert!(wt.state("main").starts_with("bisecting · "), "{}", wt.state("main"));
    assert!(work.push_target(1).is_err());
    feat.git(&["bisect", "reset"]);
    assert!(read(w.env(), r.path(), &*gh).push_target(1).is_ok());
    // Detached with nothing under way, it's on no branch: there's nothing to guess from.
    feat.git(&["checkout", "--quiet", "--detach"]);
    assert_eq!(pull_of(&read(w.env(), r.path(), &*gh), "feat"), None);
}

#[test]
fn a_rename_is_dated_by_the_file_it_made_not_by_its_old_name() {
    let w = World::new();
    let r = calc(&w);
    let docs = pushed(&w, &r, "docs", "my-notes.md");
    docs.commit(ANA, w.ago(days(3)), "Add notes", &["notes.md"]);
    let touch = |file: &str, at: jiff::Timestamp| {
        let f = std::fs::File::options().write(true).open(docs.path().join(file)).unwrap();
        f.set_modified(at.into()).unwrap();
    };
    docs.git(&["mv", "my-notes.md", "guide.md"]);
    touch("guide.md", w.ago(hours(5)));
    // Three letters into the old name is another file's name, one nobody has changed.
    touch("notes.md", w.ago(hours(1)));
    let work = read(w.env(), r.path(), &*github(&w));
    assert_eq!(at(&work, "docs").edited, Some(w.ago(hours(5))));
}

#[test]
fn a_git_from_before_worktree_list_took_z_reads_the_same_checkouts() {
    let w = World::new();
    let r = calc(&w);
    pushed(&w, &r, "feat", "b");
    let odd = w.root().join("Mi proyecto \"guía\"\nsegunda línea");
    r.git(&["worktree", "add", "--quiet", "-b", "odd", &odd.display().to_string(), "main"]);
    r.git(&["worktree", "lock", "--reason", "on a drive\nask Lea", &odd.display().to_string()]);
    let gh = github(&w);
    let new = read(w.env(), r.path(), &*gh);
    let old = read(&w.with_git_before_2_36(), r.path(), &*gh);
    assert_eq!(new.local.worktrees.len(), 3);
    assert_eq!(new, old);
}

#[test]
fn a_branch_another_checkout_is_on_outlives_its_merge() {
    let w = World::new();
    let r = calc(&w);
    let fix = pushed(&w, &r, "fix", "a");
    let merged = fix.head();
    let survives = |why: &str| {
        let kept = tidy::after_merge(w.env(), r.path(), "fix", &merged).unwrap();
        assert_eq!(r.git(&["for-each-ref", "--format=%(objectname)", "refs/heads/fix"]).trim(), merged, "{why}");
        assert_eq!(kept, LocalCopy::CheckedOut(fix.path().canonicalize().unwrap()), "{why}: it says where");
        // Tidying up keeps it for the same reason, here and on origin.
        let mut branches = tidy::survey(w.env(), r.path(), "main", &[]).unwrap();
        let found = branches.iter().find(|b| b.name == "fix").unwrap_or_else(|| panic!("fix is surveyed"));
        assert!(!found.done(), "{why}: {}", found.reason());
        assert_eq!(found.reason(), "checked out in another worktree", "{why}");
        // Even when it was checked out only after the survey.
        for b in &mut branches {
            b.fate = tidy::Fate::Done(tidy::Done::InBase);
        }
        let deleted = tidy::delete(w.env(), r.path(), &branches).unwrap();
        assert_eq!((deleted.local.len(), deleted.remote.len()), (0, 0), "{why}: {deleted:?}");
        assert_eq!(deleted.sentence(), "Kept fix: it's checked out in a worktree", "{why}");
        assert_eq!(r.git(&["rev-parse", "refs/heads/fix"]).trim(), merged, "{why}");
    };
    // It lands on main as the same change in another commit.
    r.commit(ANA, w.ago(days(2)), "Something else", &["z"]);
    r.git(&["cherry-pick", "fix"]);
    r.push("main");
    survives("checked out in a worktree");
    r.commit(ANA, w.ago(days(1)), "Change the same line", &["a"]);
    stops(&w, fix.path(), &["rebase", "--reapply-cherry-picks", "main"]);
    survives("being rebased in a worktree");
    fix.git(&["rebase", "--abort"]);
    // Once nothing has it, it goes.
    fix.git(&["checkout", "--quiet", "--detach"]);
    let after = |at: &str| tidy::after_merge(w.env(), r.path(), "fix", at).unwrap();
    assert_eq!(after(&r.head()), LocalCopy::Moved);
    assert_eq!(after(&merged), LocalCopy::Deleted);
    assert_eq!(r.git(&["for-each-ref", "refs/heads/fix"]), "");
    assert_eq!(after(&merged), LocalCopy::Absent);
}

#[test]
fn a_checkout_belongs_to_the_branch_git_pushes_it_to() {
    let w = World::new();
    let r = calc(&w);
    let (studio, ana) = (w.remote("github.com", "studio", "calc"), w.remote("github.com", "ana-ruiz", "calc"));
    w.git(w.root(), &["clone", "--quiet", "--bare", &studio.display().to_string(), &ana.display().to_string()]);
    r.git(&["remote", "add", "ana", "git@github.com:ana-ruiz/calc.git"]);
    let feat = w.root().join("feat");
    r.git(&["worktree", "add", "--quiet", "-b", "feat", &feat.display().to_string(), "origin/main"]);
    let feat = w.open(&feat);
    let head = feat.commit(ANA, w.ago(days(3)), "Work on feat", &["b"]);
    feat.git(&["push", "--quiet", "ana", "feat"]);
    feat.git(&["push", "--quiet", "origin", "feat", "feat:ana/feat"]);
    // Ana's #1 comes from a fork's feat, and Kenji's #2 from studio's own branch of that name.
    let hub = w.hub();
    let pull = |n, who, head_ref| PullData::new(n, who, head_ref, &head, w.ago(days(2)));
    hub.add_pull("studio", "calc", PullData { fork_owner: Some("ana-ruiz"), ..pull(1, hub::ANA, "feat") });
    hub.add_pull("studio", "calc", pull(2, hub::KENJI, "feat"));
    let gh = github(&w);
    let read = || read(w.env(), r.path(), &*gh);
    let set = |key: &str, value: &str| drop(r.git(&["config", key, value]));
    let unset = |key: &str| drop(r.git(&["config", "--unset", key]));

    // It started from main and everything goes to the fork: it's Ana's, not Kenji's.
    set("remote.pushDefault", "ana");
    assert_eq!(pull_of(&read(), "feat"), Some(1));
    assert!(read().push_target(2).is_err(), "it was never on that branch");
    // This branch alone goes to origin instead.
    set("branch.feat.pushRemote", "origin");
    set("push.default", "current");
    assert_eq!(pull_of(&read(), "feat"), Some(2));
    // Pulling from Kenji's and pushing to Ana's, it's for both. No one can say which.
    unset("branch.feat.pushRemote");
    unset("push.default");
    set("branch.feat.merge", "refs/heads/feat");
    assert_eq!(pull_of(&read(), "feat"), None);
    assert!(read().push_target(2).is_err());
    // With only #2 left it's for that one, but git would still send a push to the fork.
    hub.edit_pull("studio", "calc", 1, |p| p.merged = true);
    assert_eq!(pull_of(&read(), "feat"), Some(2));
    assert!(read().push_target(2).is_err());
    unset("remote.pushDefault");
    assert_eq!(read().push_target(2).unwrap().remote_branch, "feat");
    // An address for pushes alone sends them elsewhere under the same remote's name.
    set("remote.origin.pushUrl", "git@github.com:ana-ruiz/calc.git");
    assert!(read().push_target(2).is_err());
    unset("remote.origin.pushUrl");

    // Under another name here, git pushes it to the branch it tracks, to a new one, or asks.
    feat.git(&["branch", "-m", "mine"]);
    assert_eq!(read().push_target(2).unwrap().remote_branch, "feat", "it tracks that branch and no other");
    set("push.default", "upstream");
    assert_eq!(read().push_target(2).unwrap().remote_branch, "feat");
    set("push.default", "current");
    assert!(read().push_target(2).is_err(), "git would push it to origin/mine");
    unset("push.default");
    feat.git(&["branch", "-m", "feat"]);

    // A push rule of the remote's own decides before any of those.
    set("remote.origin.push", "refs/heads/*:refs/heads/ana/*");
    set("branch.feat.merge", "refs/heads/main");
    hub.add_pull("studio", "calc", pull(3, hub::ANA, "ana/feat"));
    assert_eq!(pull_of(&read(), "feat"), Some(3));
}

/// The settings that decide where `git push` goes, mixed, and each mix asked of git itself. Where
/// this says a branch, git pushes to that one; where it says none, git pushes nothing of this
/// branch's.
#[test]
fn where_a_push_goes_is_where_git_itself_sends_it() {
    let follows = [None, Some("origin/feat"), Some("origin/other"), Some("ana/feat"), Some("ana/other")];
    // Each in a world of its own, all at once: it's a git or two for every mix.
    let (asked, sent, wrong) = std::thread::scope(|s| {
        let all = follows.map(|follows| s.spawn(move || pushes(follows)));
        all.into_iter()
            .map(|t| t.join().unwrap())
            .fold((0, 0, Vec::new()), |(a, s, w), (asked, sent, wrong)| (a + asked, s + sent, [w, wrong].concat()))
    });
    assert_eq!((asked, wrong), (170, Vec::<String>::new()));
    assert!(sent > 80, "too few of these push at all to say much: {sent}");
}

/// How many mixes were tried on a branch that follows `follows`, how many of them push it, and the
/// ones read otherwise than git does.
fn pushes(follows: Option<&str>) -> (usize, usize, Vec<String>) {
    let w = World::new();
    let r = calc(&w);
    let (studio, ana) = (w.remote("github.com", "studio", "calc"), w.remote("github.com", "ana-ruiz", "calc"));
    w.git(w.root(), &["clone", "--quiet", "--bare", &studio.display().to_string(), &ana.display().to_string()]);
    r.git(&["remote", "add", "ana", "git@github.com:ana-ruiz/calc.git"]);
    r.git(&["checkout", "--quiet", "-b", "feat"]);
    for remote in ["origin", "ana"] {
        r.git(&["push", "--quiet", remote, "feat", "feat:other"]);
    }
    if let Some((remote, branch)) = follows.and_then(|f| f.split_once('/')) {
        r.git(&["config", "branch.feat.remote", remote]);
        r.git(&["config", "branch.feat.merge", &format!("refs/heads/{branch}")]);
    }
    // A commit git has to push, wherever it goes.
    r.commit(ANA, w.ago(days(1)), "Work on feat", &["b"]);
    let to_fork = ("branch.feat.pushRemote", "ana");
    let mut mixes: Vec<Vec<(&str, &str)>> = Vec::new();
    let modes = [None, Some("nothing"), Some("current"), Some("upstream"), Some("simple"), Some("matching")];
    for mode in modes.map(|m| m.map(|m| ("push.default", m))) {
        for remote in [None, Some(("remote.pushDefault", "ana")), Some(to_fork)] {
            mixes.push([mode, remote].into_iter().flatten().collect());
        }
    }
    for rule in [
        ("push.autoSetupRemote", "true"),
        ("remote.origin.push", "refs/heads/feat:refs/heads/other"),
        ("remote.ana.push", "refs/heads/*:refs/heads/mine/*"),
        ("remote.origin.pushUrl", "git@github.com:ana-ruiz/calc.git"),
    ] {
        for others in [&[][..], &[to_fork], &[("push.default", "upstream")], &[to_fork, ("push.default", "upstream")]] {
            mixes.push([&[rule][..], others].concat());
        }
    }
    let (mut pushed, mut wrong) = (0, Vec::new());
    for mix in &mixes {
        for (key, value) in mix {
            r.git(&["config", key, value]);
        }
        let local = Local::read(w.env(), r.path()).unwrap_or_else(|e| panic!("read the checkouts: {e}"));
        let said = local.worktrees[0].push.clone();
        let out = gxm_core::git::command(w.env(), r.path(), &["push", "--dry-run", "--porcelain"]).output();
        let out = out.unwrap_or_else(|e| panic!("git push: {e}"));
        let out = String::from_utf8_lossy(&out.stdout);
        let to = out.lines().find_map(|l| l.split('\t').nth(1)?.strip_prefix("refs/heads/feat:refs/heads/"));
        let sent = to.map(|to| match out.contains("ana-ruiz") {
            true => Tracking::Fork { repository: "ana-ruiz/calc".to_owned(), branch: to.to_owned() },
            false => Tracking::Origin(to.to_owned()),
        });
        pushed += usize::from(sent.is_some());
        if said != sent {
            wrong.push(format!("{follows:?} {mix:?}: {said:?}, but git {sent:?}"));
        }
        for (key, _) in mix {
            r.git(&["config", "--unset-all", key]);
        }
    }
    (mixes.len(), pushed, wrong)
}
