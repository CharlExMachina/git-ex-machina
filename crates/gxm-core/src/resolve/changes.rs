//! What isn't as git merged it, besides the conflicts: files an agent, an editor or another
//! tool changed, made, deleted or staged since the merge began, and conflicts resolved in a
//! terminal. The person sees each and chooses whether the merge takes it. None is ever
//! committed otherwise, and leaving one out never touches the file. An edit to a conflicted
//! file, away from its conflicts, is one too: that one is put back when it's not wanted.

use std::collections::BTreeSet;
use std::path::Path;

use super::began::Elsewhere;
use super::index::{self, Entry, Index, LINK, SUBMODULE, Slot};
use super::{File, Merge};
use crate::diff::{self, Hunk};
use crate::env::Env;

/// How many changes are read in full at once: past it something other than a person is at work,
/// and it's sorted out in a terminal.
const MOST: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub path: String,
    /// What git's merge had for it (the branch's own version, for a conflict), if anything.
    pub was: Option<Entry>,
    /// What the merge would take: None deletes it. Neither is given for [`State::Beside`].
    pub now: Option<Entry>,
    pub state: State,
    pub diff: Diff,
    /// What the person chose. A commit waits until they have.
    pub choice: Option<Choice>,
}

/// Where a change stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// In the worktree, not staged.
    Loose,
    Staged,
    /// Staged, while the file on disk is as git merged it: this version is only in the index.
    OnlyStaged,
    /// Staged one way, and another way on disk: taking it or leaving it would lose one of them.
    Split,
    /// A conflict the window couldn't show, resolved somewhere else.
    Resolved,
    /// An edit to a file with conflicts in the window, away from them; `back` when it can be
    /// put back as it was.
    Beside {
        back: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    /// The merge commit takes it.
    Take,
    /// It stays in the worktree, uncommitted; or, beside a conflict, it's put back.
    Leave,
}

/// What changed in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Diff {
    Lines(Vec<Hunk>),
    /// No lines to show, and why.
    Note(String),
    /// There are too many changes to read this one, so it can only be left out.
    Unread,
}

impl Change {
    /// `new`, `deleted`, `edited`, `resolved`.
    pub fn verb(&self) -> &'static str {
        match (&self.was, &self.now) {
            _ if self.state == State::Resolved => "resolved",
            _ if self.beside() => "edited",
            (None, _) => "new",
            (_, None) => "deleted",
            _ => "edited",
        }
    }

    /// What someone else changed around `file`'s conflicts, if the person hasn't accepted it.
    pub(super) fn beside_conflicts(file: &File) -> Option<Change> {
        let (hunks, back) = file.beside()?;
        let (path, state) = (file.path.clone(), State::Beside { back });
        Some(Change { path, was: None, now: None, state, diff: Diff::Lines(hunks), choice: None })
    }

    /// It's in a file with conflicts in the window.
    pub fn beside(&self) -> bool {
        matches!(self.state, State::Beside { .. })
    }

    /// Whether it can be left out of the merge.
    pub fn can_leave(&self) -> bool {
        self.stays() || self.state == State::Beside { back: true }
    }

    /// Whether leaving it out loses nothing, because the file on disk has it, and can be done.
    pub fn stays(&self) -> bool {
        match self.state {
            State::Loose => true,
            State::Staged => index::nameable(&self.path),
            State::OnlyStaged | State::Split | State::Resolved | State::Beside { .. } => false,
        }
    }

    pub fn can_take(&self) -> bool {
        self.diff != Diff::Unread && self.state != State::Split && index::nameable(&self.path)
    }

    /// Whether `self` is the change the person saw as `other`. Staging it as it was, as a commit
    /// that didn't go through does, makes it no other.
    pub fn same(&self, other: &Change) -> bool {
        let on_disk = |c: &Change| matches!(c.state, State::Loose | State::Staged);
        let alike = self.state == other.state || (on_disk(self) && on_disk(other));
        let shows = !self.beside() || self.diff == other.diff;
        alike && shows && self.path == other.path && self.was == other.was && self.now == other.now
    }

    /// Keeps the choice made of `seen`, an earlier look at the same path: while it's the very
    /// same change, or, for one left out, for as long as leaving it loses nothing.
    pub(super) fn follow(&mut self, seen: &Change) {
        let left = seen.choice == Some(Choice::Leave) && self.stays();
        if self.same(seen) || left {
            self.choice = seen.choice;
        }
    }
}

/// A look at the whole worktree, against what the merge began as.
pub struct Look {
    pub elsewhere: Vec<Elsewhere>,
    pub changes: Vec<Change>,
    /// The index as it is.
    pub index: Index,
    /// What the worktree would be committed as.
    pub disk: Index,
}

/// Looks at everything in the worktree but the conflicted files the window shows.
pub fn look(env: &Env, dir: &Path, git_dir: &Path, merge: &Merge) -> Result<Look, String> {
    let began = &merge.began;
    let index = index::read(env, dir, None)?;
    let disk = index::disk(env, dir, git_dir, &index, &began.untracked)?;
    let shown: BTreeSet<&str> = merge.files.iter().map(|f| f.path.as_str()).collect();
    let paths: BTreeSet<&String> = began.index.keys().chain(index.keys()).chain(disk.keys()).collect();
    let (mut elsewhere, mut changes) = (Vec::new(), Vec::new());
    for path in paths.into_iter().filter(|p| !shown.contains(p.as_str())) {
        if let Some(Slot::Conflicted(_)) = index.get(path) {
            let known = began.elsewhere.iter().find(|e| e.path == *path).cloned();
            elsewhere.push(known.unwrap_or_else(|| Elsewhere {
                path: path.clone(),
                why: "it conflicts since the merge began".to_owned(),
                left: None,
            }));
            continue;
        }
        let (staged, on_disk) = (index::entry(&index, path), index::entry(&disk, path));
        let (was, now, state) = match began.index.get(path) {
            Some(Slot::Conflicted([_, ours, _])) => {
                (ours.as_ref(), on_disk, if staged == on_disk { State::Resolved } else { State::Split })
            }
            slot => {
                let was = slot.and_then(Slot::merged);
                let as_left = began.apart.get(path).is_some_and(|left| left.as_ref() == on_disk);
                match (staged == was, on_disk == was || as_left) {
                    (true, true) => continue,
                    (true, false) => (was, on_disk, State::Loose),
                    (false, false) => (was, on_disk, if staged == on_disk { State::Staged } else { State::Split }),
                    (false, true) => (was, staged, State::OnlyStaged),
                }
            }
        };
        let (was, now) = (was.cloned(), now.cloned());
        changes.push(Change { path: path.clone(), was, now, state, diff: Diff::Unread, choice: None });
    }
    describe(env, dir, &merge.changes, &mut changes)?;
    Ok(Look { elsewhere, changes, index, disk })
}

/// Fills in what changed in each, from an earlier look when it's the same change.
fn describe(env: &Env, dir: &Path, seen: &[Change], changes: &mut [Change]) -> Result<(), String> {
    for (n, c) in changes.iter_mut().enumerate() {
        match seen.iter().find(|s| s.same(c)) {
            Some(same) => c.diff.clone_from(&same.diff),
            None if n < MOST => c.diff = between(env, dir, c.was.as_ref(), c.now.as_ref())?,
            None => {}
        }
        if let Some(earlier) = seen.iter().find(|s| s.path == c.path) {
            c.follow(earlier);
        }
    }
    Ok(())
}

/// What changed from one version of a file to another.
fn between(env: &Env, dir: &Path, was: Option<&Entry>, now: Option<&Entry>) -> Result<Diff, String> {
    let short = |e: Option<&Entry>| e.map_or("nothing".to_owned(), |e| e.oid.chars().take(7).collect());
    if [was, now].into_iter().flatten().any(|e| e.mode == SUBMODULE) {
        return Ok(Diff::Note(format!("A submodule, from {} to {}.", short(was), short(now))));
    }
    if let (Some(a), Some(b)) = (was, now)
        && a.oid == b.oid
    {
        return Ok(Diff::Note(match b.mode.as_str() {
            _ if a.mode == b.mode => "The same as this branch's version.".to_owned(),
            "100755" => "It can be run now; its text is the same.".to_owned(),
            LINK => "It's a symbolic link now.".to_owned(),
            _ => "It can't be run any more; its text is the same.".to_owned(),
        }));
    }
    let nothing = || index::feed(env, dir, None, &["hash-object", "-w", "-t", "blob", "--stdin"], b"");
    let id = |e: Option<&Entry>| match e {
        Some(e) => Ok(e.oid.clone()),
        None => nothing().map(|out| String::from_utf8_lossy(&out).trim().to_owned()),
    };
    let (a, b) = (id(was)?, id(now)?);
    if a == b {
        return Ok(Diff::Note("An empty file.".to_owned()));
    }
    let args = ["diff", "--no-color", "--no-ext-diff", "--no-textconv", a.as_str(), b.as_str()];
    let hunks = diff::hunks(&String::from_utf8_lossy(&index::feed(env, dir, None, &args, b"")?));
    Ok(if hunks.is_empty() {
        Diff::Note("A binary file: there are no lines to show.".to_owned())
    } else {
        Diff::Lines(hunks)
    })
}

/// What `commit` holds that `tree` doesn't, for a commit a hook changed on its way in.
pub fn added(env: &Env, dir: &Path, tree: &str, commit: &str) -> Result<Vec<Change>, String> {
    let out = index::feed(env, dir, None, &["diff-tree", "-r", "-z", "--raw", "--no-renames", tree, commit], b"")?;
    // `:100644 100755 <was> <now> M`, then the path, each ending in NUL.
    let words = index::names(&out);
    let mut changes = Vec::new();
    for pair in words.as_chunks::<2>().0 {
        let meta: Vec<&str> = pair[0].trim_start_matches(':').split(' ').collect();
        let [mode_was, mode_now, was, now, _] = meta[..] else { continue };
        let entry =
            |mode: &str, oid: &str| (mode != "000000").then(|| Entry { mode: mode.to_owned(), oid: oid.to_owned() });
        let (was, now) = (entry(mode_was, was), entry(mode_now, now));
        let diff = between(env, dir, was.as_ref(), now.as_ref())?;
        changes.push(Change { path: pair[1].clone(), was, now, state: State::Staged, diff, choice: None });
    }
    Ok(changes)
}
