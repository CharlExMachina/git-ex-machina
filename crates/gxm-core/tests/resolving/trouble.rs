//! When git, a hook or the disk says no, and when someone else changes the worktree meanwhile:
//! nothing is lost, the person is told, and they can go on.

use gxm_core::harness::Ending;
use gxm_core::resolve::flow::Phase;
use gxm_core::resolve::{Change, Choice, Event, Gone, Side};

use crate::fixture::{A, CLEAN, Fixture, Window};

const SIDES: &str = "1\n2\nours\ntheirs\n4\n5\n";

/// The merge is still under way, and nothing was committed since `head`.
fn still_merging(f: &Fixture, head: &str) {
    assert_eq!(f.head(), head);
    assert_eq!(f.git(&["rev-parse", "MERGE_HEAD"]), f.git(&["rev-parse", "origin/main"]));
}

#[test]
fn an_editor_and_the_window_dont_overwrite_each_other() {
    let f = Fixture::new(&[A, CLEAN]);
    let mut w = Window::open(&f);
    // An editor changes a line beside the conflict; then the person takes a side.
    f.write("a.txt", &f.read("a.txt").replace("1\n", "one\n"));
    w.send(Event::Take(Side::Both));
    assert_eq!(f.read("a.txt"), SIDES.replace("1\n", "one\n"), "both are in the file");
    // It changes the resolution itself: the person is shown it, with theirs beside it.
    f.write("a.txt", "one\n2\nedited\n4\n5\n");
    w.send(Event::Look);
    assert_eq!((w.shown().text(), w.shown().yours.as_deref()), ("edited\n", Some("ours\ntheirs\n")));
    assert_eq!(w.error(), "a.txt changed outside this window. Look at it again.");
    w.send(Event::Commit);
    assert!(f.git(&["rev-parse", "MERGE_HEAD"]).len() > 1, "not committed unseen");
    w.send(Event::UseMine);
    w.send(Event::Choose(change(&w, "a.txt"), Choice::Take));
    assert_eq!((f.read("a.txt"), w.flow.committable()), (SIDES.replace("1\n", "one\n"), true));
    // One it changes the moment before the commit isn't committed either.
    let head = f.head();
    let stale = w.merge().clone();
    f.write("a.txt", "one\n2\nedited again\n4\n5\n");
    let refused = f.commit(&stale);
    assert_eq!(refused, Err("a.txt changed on disk since you looked at it.".to_owned()));
    still_merging(&f, &head);
}

#[test]
fn a_file_that_cant_be_saved_blocks_the_commit_until_it_can() {
    let f = Fixture::new(&[A, CLEAN]);
    let mut w = Window::open(&f);
    let lock = |read_only: bool| {
        let at = f.dir().join("a.txt");
        let mut p = std::fs::metadata(&at).unwrap().permissions();
        p.set_readonly(read_only);
        std::fs::set_permissions(&at, p).unwrap();
    };
    lock(true);
    w.send(Event::Take(Side::Yours));
    assert_eq!(w.error(), "Couldn't save: a.txt is read-only. Nothing is committed until it is.");
    let head = f.head();
    w.send(Event::Commit);
    still_merging(&f, &head);
    lock(false);
    w.send(Event::Look);
    assert_eq!((w.error(), f.read("a.txt").as_str()), ("", "1\n2\nours\n4\n5\n"));
    w.commit();
}

#[test]
fn a_hook_a_signature_or_a_lock_that_says_no_leaves_the_merge_to_try_again() {
    let f = Fixture::new(&[A, CLEAN]);
    let head = f.head();
    let mut w = Window::open(&f);
    w.take_all(Side::Both);
    // The project's own check fails.
    f.hook("pre-commit", "echo 'a.txt: too many lines' >&2; exit 1");
    w.send(Event::Commit);
    assert!(
        w.error().starts_with("The merge isn't committed: ") && w.error().contains("too many lines"),
        "{}",
        w.error()
    );
    still_merging(&f, &head);
    f.hook("pre-commit", "exit 0");
    // Signing fails.
    f.git(&["config", "commit.gpgSign", "true"]);
    f.git(&["config", "gpg.program", "false"]);
    w.send(Event::Commit);
    assert!(w.error().contains("sign"), "{}", w.error());
    still_merging(&f, &head);
    f.git(&["config", "commit.gpgSign", "false"]);
    // Another git has the index.
    let lock = f.git(&["rev-parse", "--absolute-git-dir"]).trim().to_owned() + "/index.lock";
    std::fs::write(&lock, "").unwrap();
    w.send(Event::Commit);
    assert!(w.error().contains("index.lock"), "{}", w.error());
    still_merging(&f, &head);
    std::fs::remove_file(&lock).unwrap();
    let commit = w.commit();
    assert_eq!(f.git(&["show", &format!("{commit}:a.txt")]), SIDES);
}

#[test]
fn a_refused_push_leaves_the_commit_and_is_tried_again() {
    let f = Fixture::new(&[A, CLEAN]);
    f.hook("pre-push", "echo 'not on a Friday' >&2; exit 1");
    let before = f.pushed("feat");
    let mut w = Window::open(&f);
    w.take_all(Side::Both);
    w.send(Event::Commit);
    let made = f.head();
    let Phase::Committed { commit, pushing: None, .. } = &w.flow.phase else { panic!("{:?}", w.flow.phase) };
    assert_eq!((commit, f.pushed("feat")), (&made, before));
    assert!(w.error().contains(&made[..7]) && w.error().contains("not on a Friday"), "{}", w.error());
    // A commit made meanwhile isn't what was reviewed: it stays here.
    f.git(&["commit", "--quiet", "--allow-empty", "-m", "Later"]);
    f.hook("pre-push", "exit 0");
    w.send(Event::Push);
    assert_eq!((f.pushed("feat"), w.said.as_deref()), (made, Some("Merged main into feat and pushed it")));

    // Someone else pushed first: theirs stays, and so does the merge here.
    let f = Fixture::new(&[A, CLEAN]);
    let mut w = Window::open(&f);
    w.take_all(Side::Both);
    let theirs = f.someone_pushes("feat");
    w.send(Event::Commit);
    assert_eq!(f.pushed("feat"), theirs);
    assert!(w.error().contains("origin has commits on feat that aren't here. Pull them first"), "{}", w.error());
    w.send(Event::Close);
    assert_eq!(w.said.as_deref(), Some("The merge is committed in feat, and not pushed"));
}

#[test]
fn what_a_hook_adds_is_shown_before_its_pushed() {
    let f = Fixture::new(&[A, CLEAN]);
    f.hook("pre-commit", "echo formatted > hooked.txt; git add hooked.txt");
    let before = f.pushed("feat");
    let mut w = Window::open(&f);
    w.take_all(Side::Both);
    w.send(Event::Commit);
    let Phase::Committed { pushing: None, unseen, .. } = &w.flow.phase else { panic!("{:?}", w.flow.phase) };
    assert_eq!(unseen.iter().map(|c| (c.path.as_str(), c.verb())).collect::<Vec<_>>(), [("hooked.txt", "new")]);
    assert_eq!(f.pushed("feat"), before);
    w.send(Event::Push);
    assert_eq!(f.pushed("feat"), f.head());
}

#[test]
fn a_merge_is_picked_up_again_with_whats_resolved_to_look_over() {
    let f = Fixture::new(&[A, CLEAN]);
    Window::open(&f).send(Event::Take(Side::Both));
    // The app was closed, and opened again.
    let mut w = Window::open(&f);
    assert_eq!((w.merge().total(), w.merge().open(), w.shown().text()), (1, 0, "ours\ntheirs\n"));
    let head = f.head();
    w.send(Event::Commit);
    still_merging(&f, &head);
    w.send(Event::Resolve("ours\ntheirs\n".to_owned()));
    w.commit();
}

/// The change to `path` as the window shows it.
fn change(w: &Window, path: &str) -> Change {
    w.merge().change(path).cloned().unwrap_or_else(|| panic!("{path} isn't in {:?}", w.merge().changes))
}

#[test]
fn other_changes_go_in_or_stay_out_as_the_person_says() {
    let f = Fixture::new(&[A, CLEAN]);
    f.write("notes.txt", "from before\n");
    let mut w = Window::open(&f);
    w.take_all(Side::Both);
    f.write("fix.txt", "the merge needs this\n");
    f.write("scratch.txt", "and not this\n");
    f.write("clean.txt", "x\ny\nmain's z\ndebugging\n");
    f.git(&["add", "scratch.txt"]);
    let head = f.head();
    w.send(Event::Commit);
    still_merging(&f, &head);
    let paths: Vec<(&str, &str)> = w.merge().changes.iter().map(|c| (c.path.as_str(), c.verb())).collect();
    assert_eq!(paths, [("clean.txt", "edited"), ("fix.txt", "new"), ("scratch.txt", "new")], "not notes.txt");
    w.send(Event::Choose(change(&w, "fix.txt"), Choice::Take));
    w.send(Event::Choose(change(&w, "clean.txt"), Choice::Leave));
    w.send(Event::Choose(change(&w, "scratch.txt"), Choice::Leave));
    let commit = w.commit();
    assert_eq!(f.git(&["show", &format!("{commit}:clean.txt")]), "x\ny\nmain's z\n");
    assert_eq!(f.git(&["show", &format!("{commit}:fix.txt")]), "the merge needs this\n");
    assert_eq!(f.git(&["status", "--porcelain"]), " M clean.txt\n?? notes.txt\n?? scratch.txt\n", "left as they were");
    assert_eq!(f.read("clean.txt"), "x\ny\nmain's z\ndebugging\n");
}

#[test]
fn whats_staged_and_nowhere_else_is_taken_or_kept_never_dropped() {
    let f = Fixture::new(&[A, CLEAN]);
    let mut w = Window::open(&f);
    w.take_all(Side::Both);
    // Staged, then put back on disk: the index has the only copy.
    f.write("clean.txt", "x\nonly staged\n");
    f.git(&["add", "clean.txt"]);
    f.write("clean.txt", "x\ny\nmain's z\n");
    w.send(Event::Look);
    let c = change(&w, "clean.txt");
    assert!(!c.can_leave(), "leaving it out would lose it");
    w.send(Event::Choose(c, Choice::Leave));
    assert!(!w.flow.committable());
    w.send(Event::Abort);
    assert_eq!(
        w.said.as_deref(),
        Some("Merge aborted: feat is as it was. clean.txt changed meanwhile: it's in a stash")
    );
    assert!(f.git(&["show", "stash@{0}^2:clean.txt"]).contains("only staged"));
}

#[test]
fn a_conflicted_file_someone_deletes_is_asked_about() {
    let f = Fixture::new(&[A, CLEAN]);
    let mut w = Window::open(&f);
    w.send(Event::Take(Side::Both));
    std::fs::remove_file(f.dir().join("a.txt")).unwrap();
    w.send(Event::Look);
    assert_eq!(w.merge().files[0].gone, Gone::Asked);
    assert_eq!(w.error(), "a.txt changed outside this window. Look at it again.");
    assert!(!w.flow.committable());
    w.send(Event::Restore("a.txt".to_owned(), true));
    assert_eq!((f.read("a.txt").as_str(), w.flow.committable()), (SIDES, true));
    // Or the merge deletes it.
    std::fs::remove_file(f.dir().join("a.txt")).unwrap();
    w.send(Event::Look);
    w.send(Event::Restore("a.txt".to_owned(), false));
    let commit = w.commit();
    assert_eq!(f.git(&["ls-tree", "--name-only", &commit]), "clean.txt\n");
}

#[test]
fn whats_chosen_stays_chosen_when_the_commit_is_tried_again() {
    let f = Fixture::new(&[A, CLEAN]);
    f.hook("pre-commit", "exit 1");
    let mut w = Window::open(&f);
    w.take_all(Side::Both);
    f.write("fix.txt", "the merge needs this\n");
    w.send(Event::Look);
    w.send(Event::Choose(change(&w, "fix.txt"), Choice::Take));
    w.send(Event::Commit);
    assert!(w.error().contains("isn't committed"), "{}", w.error());
    assert!(w.flow.committable(), "asked again about the same change: {:?}", w.merge().changes);
    f.hook("pre-commit", "exit 0");
    let commit = w.commit();
    assert_eq!(f.git(&["show", &format!("{commit}:fix.txt")]), "the merge needs this\n");
}

#[test]
fn a_file_staged_one_way_and_another_way_on_disk_is_left_to_a_terminal() {
    let f = Fixture::new(&[A, CLEAN]);
    let mut w = Window::open(&f);
    w.take_all(Side::Both);
    f.write("clean.txt", "staged\n");
    f.git(&["add", "clean.txt"]);
    f.write("clean.txt", "and on disk\n");
    w.send(Event::Look);
    // Either choice would lose one of the two.
    for choice in [Choice::Take, Choice::Leave] {
        w.send(Event::Choose(change(&w, "clean.txt"), choice));
        w.send(Event::Commit);
        assert_eq!(
            (f.git(&["show", ":clean.txt"]).as_str(), f.read("clean.txt").as_str()),
            ("staged\n", "and on disk\n")
        );
    }
    f.git(&["add", "clean.txt"]);
    w.send(Event::Look);
    w.send(Event::Choose(change(&w, "clean.txt"), Choice::Take));
    let commit = w.commit();
    assert_eq!(f.git(&["show", &format!("{commit}:clean.txt")]), "and on disk\n");
}

#[test]
fn what_someone_else_wrote_is_accepted_to_the_byte() {
    let f = Fixture::new(&[("end.txt", Some("1\n2\n"), Some("1\nours\n"), Some("1\ntheirs\n"))]);
    let mut w = Window::open(&f);
    f.write("end.txt", "1\nboth");
    w.send(Event::Look);
    let text = w.shown().text().to_owned();
    w.send(Event::Resolve(text));
    w.commit();
    assert_eq!(f.read("end.txt"), "1\nboth", "without the newline they left out");
}

#[test]
fn a_worktree_with_only_some_folders_is_looked_at_all_the_same() {
    let deep = ("deep/b.txt", Some("b\n"), Some("b\n"), Some("b\n"));
    let f = Fixture::new(&[A, CLEAN, deep]);
    f.git(&["sparse-checkout", "set", "--cone", "other"]);
    let mut w = Window::open(&f);
    w.take_all(Side::Both);
    std::fs::create_dir_all(f.dir().join("deep")).unwrap();
    f.write("deep/new.txt", "outside the folders checked out\n");
    w.send(Event::Look);
    assert_eq!((w.error(), change(&w, "deep/new.txt").verb()), ("", "new"));
    w.send(Event::LeaveRest);
    let commit = w.commit();
    assert_eq!(f.git(&["ls-tree", "-r", "--name-only", &commit]), "a.txt\nclean.txt\ndeep/b.txt\n");
}

#[test]
fn an_edit_elsewhere_in_a_conflicted_file_is_shown_before_its_committed() {
    let long = |mid: &str| format!("top\n{}{mid}\n{}end\n", "a\nb\nc\nd\ne\n", "f\ng\nh\ni\nj\n");
    let (fork, ours, theirs) = (long("old"), long("ours"), long("theirs"));
    let f = Fixture::new(&[("long.txt", Some(&fork), Some(&ours), Some(&theirs)), CLEAN]);
    let mut w = Window::open(&f);
    w.take_all(Side::Yours);
    let resolved = f.read("long.txt");
    // Far from the conflict, where the panes don't show it.
    f.write("long.txt", &resolved.replace("end\n", "end\nsneaked in\n"));
    let head = f.head();
    w.send(Event::Look);
    w.send(Event::Commit);
    still_merging(&f, &head);
    let c = change(&w, "long.txt");
    assert!(format!("{:?}", c.diff).contains("sneaked in"), "{:?}", c.diff);
    // Put back, it's as the person resolved it.
    let mut other = Window { on: &f, flow: w.flow.clone(), said: None };
    other.send(Event::Choose(c.clone(), Choice::Leave));
    assert_eq!((f.read("long.txt"), other.flow.committable()), (resolved.clone(), true));
    // Or it goes in, and is asked about again only when it changes again.
    f.write("long.txt", &resolved.replace("end\n", "end\nsneaked in\n"));
    w.send(Event::Choose(c.clone(), Choice::Take));
    w.send(Event::Look);
    assert!(w.flow.committable(), "{:?}", w.merge().changes);
    f.write("long.txt", &resolved.replace("end\n", "end\nsneaked in\ntwice\n"));
    w.send(Event::Look);
    w.send(Event::Choose(c, Choice::Take));
    assert!(!w.flow.committable(), "what was chosen isn't what's there now");
    // Aborted unseen, it's kept.
    w.send(Event::Abort);
    assert!(f.git(&["show", "stash@{0}:long.txt"]).contains("twice"));
}

#[test]
fn an_edit_elsewhere_in_a_conflicted_file_is_shown_when_the_merge_is_picked_up() {
    let f = Fixture::new(&[A, CLEAN]);
    Window::open(&f).send(Event::Take(Side::Both));
    f.write("a.txt", &format!("{}more\n", f.read("a.txt")));
    let mut w = Window::open(&f);
    w.send(Event::Go(0));
    assert!(!w.flow.committable());
    w.send(Event::Choose(change(&w, "a.txt"), Choice::Take));
    let commit = w.commit();
    assert_eq!(f.git(&["show", &format!("{commit}:a.txt")]), format!("{SIDES}more\n"));
}

#[test]
fn an_agents_work_no_one_looked_at_is_kept_when_the_merge_is_aborted() {
    let f = Fixture::new(&[A, CLEAN]);
    let mut w = Window::open(&f);
    w.send(Event::Ask("Claude".to_owned()));
    w.send(Event::AgentStarted(Ok(0.0)));
    f.write("a.txt", "1\n2\nthe agent's\n4\n5\n");
    w.send(Event::AgentEnded(Ending::Completed));
    w.send(Event::Abort);
    assert_eq!(f.git(&["show", "stash@{0}:a.txt"]), "1\n2\nthe agent's\n4\n5\n");
}
