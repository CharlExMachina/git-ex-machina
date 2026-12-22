//! What resolving must never do: commit, push, abort or overwrite anything the person didn't see
//! and choose. Each test sets the trap with plain git, in a small repository whose `feat`
//! conflicts with main.

use gxm_core::resolve::{Event, Side};

use crate::fixture::{A, CLEAN, Fixture, Window};

/// The files a commit holds, against its first parent.
fn holds(f: &Fixture, commit: &str) -> String {
    f.git(&["diff", "--name-only", &format!("{commit}^1"), commit])
}

#[test]
fn a_file_staged_beside_the_conflicts_is_never_committed_unseen() {
    let f = Fixture::new(&[A, CLEAN]);
    let mut m = f.begin();
    f.take_all(&mut m, Side::Both);
    f.write("extra.txt", "not a conflict\n");
    f.git(&["add", "extra.txt"]);
    let before = f.pushed("feat");
    let refused = f.commit(&m);
    assert!(refused.is_err(), "extra.txt was committed: {}", holds(&f, &f.head()));
    assert!(refused.unwrap_err().contains("extra.txt"));
    assert_eq!(f.pushed("feat"), before);
    assert_eq!(f.read("extra.txt"), "not a conflict\n", "and never thrown away");
}

#[test]
fn a_file_git_merged_by_itself_and_someone_changed_since_is_never_committed_unseen() {
    let f = Fixture::new(&[A, CLEAN]);
    let mut m = f.begin();
    f.take_all(&mut m, Side::Both);
    f.write("clean.txt", "x\ny\nsomething else\n");
    let refused = f.commit(&m);
    assert!(refused.is_err(), "it committed without a word about clean.txt");
}

#[test]
fn what_a_hook_adds_to_the_commit_isnt_pushed_unseen() {
    let f = Fixture::new(&[A, CLEAN]);
    f.hook("pre-commit", "echo formatted > hooked.txt; git add hooked.txt");
    let mut m = f.begin();
    f.take_all(&mut m, Side::Both);
    let before = f.pushed("feat");
    f.commit(&m).ok();
    assert_eq!(f.pushed("feat"), before, "pushed, holding {}", holds(&f, &f.head()));
}

#[test]
fn another_merge_under_way_is_refused_and_left_alone() {
    let f = Fixture::new(&[A, CLEAN]);
    f.git(&["branch", "other", "origin/main~1"]);
    let other = f.git(&["commit-tree", "-p", "other", "-m", "Other", "origin/main^{tree}"]);
    f.try_git(&["merge", "--no-ff", "--no-commit", other.trim()]).ok();
    assert_eq!(f.git(&["rev-parse", "MERGE_HEAD"]), other);
    let refused = f.try_begin();
    assert!(refused.is_err(), "it was taken for a merge of main");
    assert_eq!(f.git(&["rev-parse", "MERGE_HEAD"]), other);
}

#[test]
fn a_merge_started_since_is_neither_aborted_nor_committed() {
    let f = Fixture::new(&[A, CLEAN]);
    let mut m = f.begin();
    f.take_all(&mut m, Side::Both);
    // In a terminal, the person gave this one up and started another.
    f.git(&["merge", "--abort"]);
    let other = f.git(&["commit-tree", "-p", "origin/main~1", "-m", "Other", "origin/main^{tree}"]);
    f.try_git(&["merge", "--no-ff", "--no-commit", other.trim()]).ok();
    assert!(f.abort(&m).is_err(), "it aborted someone else's merge");
    assert_eq!(f.git(&["rev-parse", "MERGE_HEAD"]), other);
    f.write("a.txt", "1\n2\nours\ntheirs\n4\n5\n");
    let head = f.head();
    assert!(f.commit(&m).is_err(), "it committed someone else's merge");
    assert_eq!(f.head(), head);
}

#[test]
fn a_merge_of_another_branch_checked_out_since_isnt_committed() {
    let f = Fixture::new(&[A, CLEAN]);
    let mut m = f.begin();
    f.take_all(&mut m, Side::Both);
    // Same commit, same MERGE_HEAD, another branch.
    f.git(&["branch", "not-feat"]);
    f.git(&["symbolic-ref", "HEAD", "refs/heads/not-feat"]);
    assert!(f.commit(&m).is_err(), "it committed to not-feat");
    assert!(f.abort(&m).is_err(), "it aborted a merge on not-feat");
}

#[test]
fn aborting_keeps_what_changed_since_the_merge_began() {
    let f = Fixture::new(&[A, CLEAN]);
    f.write("notes.txt", "mine, from before\n");
    let m = f.begin();
    f.write("new.txt", "written during the merge\n");
    f.git(&["add", "new.txt"]);
    f.write("clean.txt", "x\ny\nedited\n");
    let aborted = f.abort(&m);
    assert_eq!(aborted, Ok(vec!["clean.txt".to_owned(), "new.txt".to_owned()]));
    assert_eq!(f.read("notes.txt"), "mine, from before\n");
    let kept = f.git(&["stash", "show", "-p", "stash@{0}"]);
    assert!(kept.contains("+written during the merge") && kept.contains("+edited"), "gone: {kept}");
    assert_eq!(f.git(&["status", "--porcelain"]), "?? notes.txt\n");
}

#[test]
fn the_push_goes_to_the_branch_it_names() {
    // Made with `git checkout -b feat origin/main`, and set to push where it tracks.
    let f = Fixture::with(&[A, CLEAN], |git| {
        git(&["config", "push.default", "upstream"]);
    });
    f.git(&["branch", "--quiet", "--set-upstream-to", "origin/main", "feat"]);
    let mut m = f.begin();
    f.take_all(&mut m, Side::Both);
    let main = f.pushed("main");
    let commit = f.commit(&m);
    assert_eq!(f.pushed("main"), main, "the merge was pushed to main");
    assert_eq!(commit, Ok(f.pushed("feat")));
}

#[test]
fn the_push_is_never_forced_whatever_the_settings_say() {
    let f = Fixture::with(&[A, CLEAN], |git| {
        git(&["config", "remote.origin.push", "+refs/heads/*:refs/heads/*"]);
    });
    let mut m = f.begin();
    f.take_all(&mut m, Side::Both);
    let theirs = f.someone_pushes("feat");
    let refused = f.commit(&m);
    assert_eq!(f.pushed("feat"), theirs, "someone else's commit was overwritten");
    assert!(refused.is_err());
}

#[test]
fn the_message_doesnt_carry_gits_notes_to_the_person() {
    let f = Fixture::new(&[A, CLEAN]);
    let mut m = f.begin();
    f.take_all(&mut m, Side::Both);
    f.commit(&m).unwrap();
    assert_eq!(f.git(&["log", "-1", "--format=%B"]).trim(), "Merge remote-tracking branch 'origin/main' into feat");
}

#[test]
fn files_git_ignores_or_was_told_to_overlook_arent_overwritten() {
    let secret = (".env", None, None, Some("KEY=main's\n"));
    let ignore = (".gitignore", Some(""), Some(".env\n"), Some(""));
    let f = Fixture::new(&[A, ignore, secret]);
    f.write(".env", "KEY=mine\n");
    let begun = f.try_begin();
    assert_eq!(f.read(".env"), "KEY=mine\n", "main's .env was written over the ignored one ({begun:?})");
    assert!(begun.unwrap_err().contains(".env"));

    let f = Fixture::new(&[A, CLEAN]);
    f.git(&["update-index", "--assume-unchanged", "clean.txt"]);
    f.write("clean.txt", "x\ny\nlocal settings\n");
    let begun = f.try_begin();
    assert_eq!(f.read("clean.txt"), "x\ny\nlocal settings\n", "a local change was lost ({begun:?})");
    assert!(begun.unwrap_err().contains("clean.txt"));
}

#[test]
fn a_conflict_git_remembers_a_resolution_of_is_still_shown() {
    let f = Fixture::with(&[A, CLEAN], |git| {
        git(&["config", "rerere.enabled", "true"]);
        git(&["config", "rerere.autoUpdate", "true"]);
    });
    f.try_git(&["merge", "origin/main"]).ok();
    f.write("a.txt", "1\n2\nremembered\n4\n5\n");
    f.git(&["commit", "--quiet", "-am", "Resolved once"]);
    f.git(&["reset", "--quiet", "--hard", "HEAD~1"]);
    let m = f.begin();
    assert_eq!(m.total(), 1, "resolved without a word: {}", f.read("a.txt"));
}

#[test]
fn an_ignored_file_isnt_overwritten_however_main_comes_to_have_one_there() {
    // The branch stopped tracking .env, and keeps one of its own; main changed the old one.
    let ignore = (".gitignore", Some(""), Some(".env\n"), Some(""));
    let f = Fixture::new(&[A, ignore, (".env", Some("KEY=1\n"), None, Some("KEY=2\n"))]);
    f.write(".env", "KEY=mine\n");
    let begun = f.try_begin();
    assert_eq!(f.read(".env"), "KEY=mine\n", "{begun:?}");
    assert!(begun.unwrap_err().contains(".env"));
    // The branch renamed a folder main adds a file to: git moves that file along.
    let f = Fixture::new(&[
        A,
        (".gitignore", Some(""), Some("new/local.txt\n"), Some("")),
        ("old/a.txt", Some("a file\nto move\n"), None, Some("a file\nto move\n")),
        ("new/a.txt", None, Some("a file\nto move\n"), None),
        ("old/local.txt", None, None, Some("main's\n")),
    ]);
    f.write("new/local.txt", "mine\n");
    let begun = f.try_begin();
    assert_eq!(f.read("new/local.txt"), "mine\n", "{begun:?}");
    assert!(begun.unwrap_err().contains("new/local.txt"));
}

#[test]
fn settings_that_change_what_a_merge_or_a_push_is_dont_change_these() {
    let f = Fixture::with(&[A, CLEAN], |git| {
        git(&["config", "branch.feat.mergeOptions", "--squash"]);
        git(&["config", "branch.autoSetupMerge", "always"]);
    });
    // The branch tracks main here, on this computer.
    f.git(&["config", "branch.feat.remote", "."]);
    let mut w = Window::open(&f);
    w.take_all(Side::Both);
    w.commit();
}

#[test]
fn the_push_takes_no_other_repository_with_it() {
    let f = Fixture::with(&[A, CLEAN], |git| {
        git(&["config", "push.recurseSubmodules", "on-demand"]);
        git(&["config", "protocol.file.allow", "always"]);
    });
    let lib = f.world.repo("github.com", "studio", "lib");
    lib.commit(gxm_world::fixtures::ANA, f.env().now(), "Start", &["lib.txt"]);
    f.world.git(lib.path(), &["push", "--quiet", "origin", "main"]);
    let url = "git@github.com:studio/lib.git";
    f.git(&["-c", "protocol.file.allow=always", "submodule", "--quiet", "add", "-b", "main", url, "lib"]);
    // A commit in the submodule that was never pushed, which the branch points at.
    let inside = f.world.open(&f.dir().join("lib"));
    inside.commit(gxm_world::fixtures::ANA, f.env().now(), "Not ready", &["more.txt"]);
    f.git(&["add", "lib"]);
    f.git(&["commit", "--quiet", "-m", "Use lib"]);
    let before = f.world.remote_head("github.com", "studio", "lib", "main");
    let mut w = Window::open(&f);
    w.take_all(Side::Both);
    w.send(Event::Commit);
    assert_eq!(f.world.remote_head("github.com", "studio", "lib", "main"), before, "lib was pushed too");
    assert!(w.error().contains("not be found on any remote") && w.error().contains("lib"), "{}", w.error());
}

#[test]
fn an_edit_around_a_conflict_isnt_committed_because_no_one_listed_it() {
    let f = Fixture::new(&[A, CLEAN]);
    let mut m = f.begin();
    f.take_all(&mut m, Side::Both);
    f.write("a.txt", &format!("{}sneaked in\n", f.read("a.txt")));
    // Read again, and not said to be among the changes.
    f.save(&mut m);
    let head = f.head();
    assert!(m.changes.is_empty() && f.commit(&m).is_err());
    assert_eq!(f.head(), head);
}
