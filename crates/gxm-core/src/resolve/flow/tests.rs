use std::path::PathBuf;

use super::*;
use crate::resolve::merge::Saved;
use crate::resolve::{File, Resolution, changes};

fn target() -> Target {
    Target {
        repo: PathBuf::from("/code/atlas-web"),
        worktree: PathBuf::from("/worktrees/avatar-loading"),
        worktree_name: "avatar-loading".to_owned(),
        local: "perf/avatar-loading".to_owned(),
        branch: "perf/avatar-loading".to_owned(),
        base: "main".to_owned(),
        remote: "origin".to_owned(),
        number: 118,
        title: "Load avatars in parallel".to_owned(),
    }
}

fn merge() -> Merge {
    let two = "a\n<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> origin/main\nb\n<<<<<<< HEAD\nmine\n=======\n>>>>>>> origin/main\n";
    let one = "<<<<<<< HEAD\nx\n=======\ny\n>>>>>>> origin/main\n";
    Merge { files: vec![File::parse("src/a.rs", two), File::parse("src/b.rs", one)], ..Merge::default() }
}

/// A flow resolving `merge()`.
fn resolving() -> Flow {
    let mut f = Flow::default();
    let effects = step(&mut f, Event::Open(target()));
    assert_eq!(effects, [Effect::Show, Effect::Merge(1, target())]);
    assert_eq!(step(&mut f, Event::Open(target())), [Effect::Show], "one merge at a time");
    assert_eq!(step(&mut f, Event::Merged(1, Ok(merge()))), [Effect::Refill]);
    f
}

fn open(f: &Flow) -> usize {
    f.merge.as_ref().map_or(0, Merge::open)
}

/// The save `effects` ask for: its attempt, and the files as they'd be written.
fn save(effects: &[Effect]) -> (u64, Merge) {
    let found = effects.iter().find_map(|e| match e {
        Effect::Sync(a, _, m) => Some((*a, m.clone())),
        _ => None,
    });
    found.unwrap_or_else(|| panic!("no save in {effects:?}"))
}

/// What that save finds when no one else touched anything.
fn all_saved(m: &Merge) -> Synced {
    let files = m.files.iter().cloned().map(Saved::Yes).collect();
    Synced { files, elsewhere: Vec::new(), changes: Vec::new() }
}

/// Lands every save `effects` ask for, as if no one else touched anything; the other effects.
fn settle(f: &mut Flow, mut effects: Vec<Effect>) -> Vec<Effect> {
    let mut rest = Vec::new();
    while let Some(i) = effects.iter().position(|e| matches!(e, Effect::Sync(..))) {
        let (a, m) = save(&effects);
        effects.remove(i);
        rest.append(&mut effects);
        effects = step(f, Event::Synced(a, Ok(all_saved(&m))));
    }
    rest.append(&mut effects);
    rest.retain(|e| *e != Effect::Refill);
    rest
}

fn shown(f: &Flow) -> super::super::Conflict {
    f.merge.as_ref().and_then(|m| m.conflict(f.current)).map(|(_, c)| c.clone()).unwrap()
}

/// Takes `side` for every conflict, and saves.
fn take_all(f: &mut Flow, side: Side) {
    for n in 0..3 {
        step(f, Event::Go(n));
        let effects = step(f, Event::Take(side));
        settle(f, effects);
    }
}

#[test]
fn walking_and_resolving_saves_each_change_and_commits_once_none_are_left() {
    let mut f = resolving();
    assert_eq!((f.phase.clone(), f.current, open(&f)), (Phase::Resolving, 0, 3));
    step(&mut f, Event::Step(-1));
    assert_eq!(f.current, 2, "back from the first wraps to the last, across files");
    step(&mut f, Event::Step(1));
    assert_eq!(f.current, 0);
    // A side: saved at once, and shown.
    let effects = step(&mut f, Event::Take(Side::Base));
    let (_, m) = save(&effects);
    assert!(m.files[0].render().starts_with("a\ntheirs\nb\n") && effects.contains(&Effect::Refill));
    settle(&mut f, effects);
    assert_eq!(step(&mut f, Event::Commit), [], "two still open");
    // By hand: on to the next open one.
    step(&mut f, Event::Go(1));
    assert!(step(&mut f, Event::Resolve("<<<<<<< x\n".to_owned())).is_empty());
    assert!(f.error.is_some(), "markers are refused");
    let effects = step(&mut f, Event::Resolve("mine, kept".to_owned()));
    settle(&mut f, effects);
    assert_eq!(f.current, 2);
    let c = f.merge.as_ref().and_then(|m| m.conflict(1)).map(|(_, c)| c.resolution.clone());
    assert_eq!(c, Some(Some(Resolution { text: "mine, kept\n".to_owned(), by: By::Hand, seen: true })));
    let effects = step(&mut f, Event::Resolve("x\ny\n".to_owned()));
    settle(&mut f, effects);
    let by = f.merge.as_ref().and_then(|m| m.conflict(2)).and_then(|(_, c)| c.resolution.clone()).map(|r| r.by);
    assert_eq!(by, Some(By::Side(Side::Both)), "what a side gives counts as that side");
    assert_eq!(open(&f), 0);
    let effects = step(&mut f, Event::Commit);
    let [Effect::Commit(a, ..)] = effects.as_slice() else { panic!("{effects:?}") };
    let a = *a;
    assert!(step(&mut f, Event::Take(Side::Yours)).is_empty(), "nothing changes while committing");
    assert!(step(&mut f, Event::Look).is_empty(), "nor is anything saved");
    let done = || Ok(Committed { commit: "1234567890".to_owned(), unseen: Vec::new() });
    assert!(step(&mut f, Event::Committed(a + 9, done())).is_empty(), "a stale answer");
    let effects = step(&mut f, Event::Committed(a, done()));
    let [Effect::Push(b, _, _, commit)] = effects.as_slice() else { panic!("{effects:?}") };
    assert_eq!(commit, "1234567890", "that very commit");
    let done = step(&mut f, Event::Pushed(*b, Ok(())));
    assert_eq!(done, [Effect::Close, Effect::Done("Merged main into perf/avatar-loading and pushed it".to_owned())]);
    assert_eq!(f.phase, Phase::Closed);
}

#[test]
fn nothing_is_committed_before_it_is_saved() {
    let mut f = resolving();
    take_all(&mut f, Side::Yours);
    // A correction, and Commit pressed before it's on disk.
    let effects = step(&mut f, Event::Take(Side::Base));
    let (a, m) = save(&effects);
    assert_eq!(step(&mut f, Event::Commit), [], "the save is still running");
    assert!(f.about_to_commit());
    assert!(step(&mut f, Event::Take(Side::Yours)).is_empty(), "what's committed is what was there on the press");
    let effects = step(&mut f, Event::Synced(a, Ok(all_saved(&m))));
    let Some(Effect::Commit(_, _, committed)) = effects.last() else { panic!("{effects:?}") };
    assert_eq!(committed.files[1].on_disk(), "y\n");
}

#[test]
fn saves_run_one_at_a_time_and_the_last_edit_is_the_last_written() {
    let mut f = resolving();
    let effects = step(&mut f, Event::Take(Side::Yours));
    let (a, first) = save(&effects);
    let effects = step(&mut f, Event::Take(Side::Base));
    assert_eq!(effects, [Effect::Refill], "the first is still being written");
    let effects = step(&mut f, Event::Synced(a, Ok(all_saved(&first))));
    let (b, second) = save(&effects);
    assert!(b > a && second.files[0].render().starts_with("a\ntheirs\n"));
    assert!(second.files[0].on_disk().starts_with("a\nours\n"), "it knows what the first one wrote");
    settle(&mut f, effects);
    assert!(f.saved());
}

#[test]
fn a_failed_save_blocks_the_commit() {
    let mut f = resolving();
    take_all(&mut f, Side::Yours);
    let effects = step(&mut f, Event::Take(Side::Base));
    let (a, m) = save(&effects);
    step(&mut f, Event::Commit);
    let mut found = all_saved(&m);
    found.files[1] = Saved::Failed("src/b.rs is read-only".to_owned());
    let effects = step(&mut f, Event::Synced(a, Ok(found)));
    assert_eq!(effects, [Effect::Refill], "the commit that waited doesn't go");
    assert_eq!(f.error.as_deref(), Some("Couldn't save: src/b.rs is read-only. Nothing is committed until it is."));
    assert!(!f.committable() && !f.saved());
    assert_eq!(step(&mut f, Event::Commit), []);
    assert!(f.error.is_some());
    // Tried again, it works.
    let effects = step(&mut f, Event::Look);
    settle(&mut f, effects);
    assert_eq!((f.error.clone(), f.saved(), f.committable()), (None, true, true));
}

#[test]
fn what_someone_else_wrote_is_looked_at_before_its_committed() {
    let mut f = resolving();
    take_all(&mut f, Side::Yours);
    // An editor changes src/b.rs; the click on Commit also brings the window forward.
    let effects = step(&mut f, Event::Look);
    let (a, m) = save(&effects);
    step(&mut f, Event::Commit);
    let mut found = all_saved(&m);
    found.files[1] = Saved::Changed("x, and more\n".to_owned());
    assert_eq!(step(&mut f, Event::Synced(a, Ok(found))), [Effect::Refill]);
    assert_eq!(f.error.as_deref(), Some("src/b.rs changed outside this window. Look at it again."));
    let c = shown(&f);
    assert_eq!((c.text(), c.yours.as_deref()), ("x, and more\n", Some("x\n")), "both are there");
    assert!(!f.committable());
    // The person's own goes back, or theirs is accepted.
    let mut g = f.clone();
    let effects = step(&mut g, Event::UseMine);
    settle(&mut g, effects);
    assert_eq!((shown(&g).disk.as_str(), g.committable()), ("x\n", true));
    let effects = step(&mut f, Event::Resolve("x, and more\n".to_owned()));
    settle(&mut f, effects);
    let c = shown(&f);
    assert_eq!((c.resolution.map(|r| r.by), c.yours, f.committable()), (Some(By::Outside), None, true));
}

#[test]
fn whats_typed_waits_beside_its_conflict() {
    let mut f = resolving();
    take_all(&mut f, Side::Yours);
    step(&mut f, Event::Go(0));
    step(&mut f, Event::Typed(Some("half a thou".to_owned())));
    step(&mut f, Event::Step(1));
    assert!(!f.committable(), "an edit isn't resolved yet");
    step(&mut f, Event::Step(-1));
    assert_eq!(shown(&f).draft.as_deref(), Some("half a thou"));
    // Reset drops what's typed first, then the resolution.
    assert_eq!(step(&mut f, Event::Reset), [Effect::Refill]);
    assert_eq!((shown(&f).draft, shown(&f).text().to_owned()), (None, "ours\n".to_owned()));
    let effects = step(&mut f, Event::Reset);
    settle(&mut f, effects);
    assert!(shown(&f).disk.starts_with("<<<<<<<"));
}

#[test]
fn other_changes_are_chosen_one_by_one_as_they_were_seen() {
    let change = |oid: &str| Change {
        path: "extra.txt".to_owned(),
        was: None,
        now: Some(crate::resolve::Entry { mode: "100644".to_owned(), oid: oid.to_owned() }),
        state: changes::State::Loose,
        diff: changes::Diff::Lines(Vec::new()),
        choice: None,
    };
    let mut f = resolving();
    take_all(&mut f, Side::Yours);
    let found = |f: &mut Flow, c: Change| {
        let effects = step(f, Event::Look);
        let (a, m) = save(&effects);
        step(f, Event::Synced(a, Ok(Synced { changes: vec![c], ..all_saved(&m) })));
    };
    found(&mut f, change("1"));
    assert!(!f.committable(), "extra.txt isn't decided");
    step(&mut f, Event::Next);
    assert_eq!(f.looking.as_deref(), Some("extra.txt"));
    // It changes again while it's on screen: the press was for what was there.
    found(&mut f, change("2"));
    step(&mut f, Event::Choose(change("1"), Choice::Take));
    assert!(!f.committable());
    step(&mut f, Event::Choose(change("2"), Choice::Take));
    assert!(f.committable());
    // Taken, then changed: to be looked at again. Left out, it stays left out.
    found(&mut f, change("3"));
    assert!(!f.committable());
    step(&mut f, Event::LeaveRest);
    assert!(f.committable());
    found(&mut f, change("4"));
    assert!(f.committable());
}

#[test]
fn a_refused_push_keeps_the_commit_and_pushes_that_one_again() {
    let mut f = resolving();
    take_all(&mut f, Side::Yours);
    let effects = step(&mut f, Event::Commit);
    let [Effect::Commit(a, ..)] = effects.as_slice() else { panic!("{effects:?}") };
    let done = Committed { commit: "1234567890".to_owned(), unseen: Vec::new() };
    let effects = step(&mut f, Event::Committed(*a, Ok(done)));
    let [Effect::Push(b, ..)] = effects.as_slice() else { panic!("{effects:?}") };
    assert_eq!(step(&mut f, Event::Pushed(*b, Err("rejected".to_owned()))), []);
    assert_eq!(f.error.as_deref(), Some("The merge is committed here as 1234567, but the push was refused: rejected"));
    let effects = step(&mut f, Event::Push);
    let [Effect::Push(c, _, _, commit)] = effects.as_slice() else { panic!("{effects:?}") };
    assert_eq!(commit, "1234567890");
    let c = *c;
    assert_eq!(step(&mut f, Event::Push), [], "one push at a time");
    assert_eq!(step(&mut f, Event::Pushed(c - 1, Ok(()))), [], "a stale answer");
    step(&mut f, Event::Pushed(c, Err("rejected".to_owned())));
    // Closed here, it says where the commit is.
    let effects = step(&mut f, Event::Close);
    let said = "The merge is committed in avatar-loading, and not pushed".to_owned();
    assert_eq!(effects, [Effect::Close, Effect::Done(said)]);
}

#[test]
fn aborting_closes_and_a_merge_that_wont_start_says_why() {
    let mut f = resolving();
    // Pressed while a save runs, it waits: nothing is written after it.
    let effects = step(&mut f, Event::Take(Side::Yours));
    let (a, m) = save(&effects);
    assert_eq!(step(&mut f, Event::Abort), []);
    let effects = step(&mut f, Event::Synced(a, Ok(all_saved(&m))));
    let Some(Effect::Abort(a, ..)) = effects.last() else { panic!("{effects:?}") };
    let effects = step(&mut f, Event::Aborted(*a, Ok(Vec::new())));
    assert_eq!(effects, [Effect::Close, Effect::Done("Merge aborted: avatar-loading is as it was".to_owned())]);
    assert!(f.merge.is_none());

    let effects = step(&mut f, Event::Open(target()));
    let [_, Effect::Merge(b, _)] = effects.as_slice() else { panic!("{effects:?}") };
    step(&mut f, Event::Merged(*b, Err("uncommitted changes".to_owned())));
    assert_eq!(f.phase, Phase::Failed("uncommitted changes".to_owned()));
    step(&mut f, Event::Close);
    assert_eq!(f.phase, Phase::Closed);
}

#[test]
fn another_pull_request_waits_for_this_one() {
    let mut f = resolving();
    let effects = step(&mut f, Event::Open(Target { number: 121, ..target() }));
    assert_eq!(effects[0], Effect::Show);
    settle(&mut f, effects);
    assert_eq!(f.target.as_ref().map(|t| t.number), Some(118));
    assert!(f.error.as_deref().is_some_and(|e| e.contains("#118") && e.contains("#121")), "{:?}", f.error);
}

#[test]
fn a_merge_given_up_elsewhere_ends_here_too() {
    let mut f = resolving();
    let effects = step(&mut f, Event::Look);
    let (a, _) = save(&effects);
    step(&mut f, Event::Synced(a, Err(Refused::Gone("Given up.".to_owned()))));
    assert_eq!(f.phase, Phase::Over("Given up.".to_owned()));
    for e in [Event::Commit, Event::Abort, Event::Look, Event::Push, Event::Take(Side::Yours)] {
        assert_eq!(step(&mut f, e), []);
    }
    let effects = step(&mut f, Event::Close);
    assert_eq!(effects, [Effect::Close, Effect::Done("avatar-loading is left as it is".to_owned())]);
}

#[test]
fn the_agent_works_alone_then_what_it_resolved_is_read_back() {
    let mut f = resolving();
    let effects = step(&mut f, Event::Take(Side::Yours));
    // Asked while a save runs, it starts once that's done.
    assert_eq!(step(&mut f, Event::Ask("Claude Code".to_owned())), []);
    let effects = settle(&mut f, effects);
    let [Effect::StartAgent(_, prompt)] = effects.as_slice() else { panic!("{effects:?}") };
    assert!(prompt.contains("src/a.rs:4"), "{prompt}");
    assert!(!prompt.contains("src/a.rs:2"), "what's resolved isn't asked again: {prompt}");
    assert!(step(&mut f, Event::Take(Side::Base)).is_empty(), "the agent has the files");
    step(&mut f, Event::AgentStarted(Ok(12.0)));
    assert!(step(&mut f, Event::Look).is_empty(), "nothing is written while it works");
    step(&mut f, Event::AgentSaid("✎ edited src/b.rs".to_owned()));
    assert!(
        matches!(&f.agent, Agent::Working { conflicts: 2, since, last, .. } if *since == 12.0 && last == "✎ edited src/b.rs")
    );
    assert_eq!(step(&mut f, Event::Stop), [Effect::StopAgent]);
    let effects = step(&mut f, Event::AgentEnded(Ending::Completed));
    let (a, m) = save(&effects);
    let mut found = all_saved(&m);
    found.files[1] = Saved::Changed("x and y\n".to_owned());
    step(&mut f, Event::Synced(a, Ok(found)));
    assert_eq!(f.agent, Agent::Idle);
    assert_eq!(open(&f), 1);
    assert_eq!(
        f.agent_said.as_deref(),
        Some("Claude Code finished: it resolved 1 of 2. Review what it wrote, then commit.")
    );
    assert_eq!(f.current, 1, "the one still open");
    // What it wrote is seen before it's committed.
    let effects = step(&mut f, Event::Resolve("mine\n".to_owned()));
    settle(&mut f, effects);
    assert_eq!((f.current, open(&f), f.committable()), (2, 0, false));
    let effects = step(&mut f, Event::Resolve("x and y\n".to_owned()));
    settle(&mut f, effects);
    assert_eq!((shown(&f).resolution.map(|r| r.by), f.committable()), (Some(By::Agent), true));
}
