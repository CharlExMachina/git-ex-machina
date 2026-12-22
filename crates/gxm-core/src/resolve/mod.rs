//! Resolving a pull request's conflicts with its base: its base, freshly fetched, is merged into
//! its branch inside its worktree, so every conflict shows at once; each is resolved (by taking
//! a side, by hand, or by the person's coding agent); then the merge is committed and pushed, or
//! aborted, which puts the worktree back as it was.
//!
//! It works on the person's behalf, so it never commits, pushes, aborts or overwrites anything
//! they didn't see and choose: every step is checked against what the merge [`Began`] as.
//!
//! - [`markers`] reads git's conflict markers, [`scope`] names what a conflict sits in, and
//!   [`File`] keeps a file's conflicts and what each was resolved with, following them
//!   ([`align`]) when someone changes the file.
//! - [`merge`] runs git: [`begin`](merge::begin), [`sync`](merge::sync) (save, and see what
//!   changed), [`commit`](merge::commit), [`push`](merge::push), [`abort`](merge::abort).
//! - [`changes`] finds what else changed since the merge began, for the person to take or leave.
//! - [`why`] finds the commits on the base that changed each conflict's lines, and their pull
//!   requests; [`lockfile`] writes a generated lockfile again when it's asked to.
//! - [`flow`] is the whole of it as a machine, and [`prompt`] what an agent is asked.
//!
//! Everything that runs git or reads files blocks, so the app runs it off the UI thread.

mod align;
pub mod began;
pub mod changes;
mod disk;
pub mod file;
pub mod flow;
mod index;
pub mod lockfile;
pub mod markers;
pub mod merge;
pub mod prompt;
pub mod scope;
mod start;
pub mod why;

use std::path::PathBuf;
use std::sync::Arc;

use jiff::Timestamp;

pub use began::{Began, Elsewhere, Refused};
pub use changes::{Change, Choice};
pub use file::{File, Gone, Kept};
pub use flow::{Agent, Effect, Event, Flow, Phase};
pub use index::Entry;
pub use lockfile::{Lockfile, Rewrite};
pub use markers::Hunk;

/// The pull request whose conflicts are resolved, and where.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    /// The repository's main checkout.
    pub repo: PathBuf,
    /// The pull request's worktree, where the merge happens.
    pub worktree: PathBuf,
    /// The worktree's folder name: `avatar-loading`.
    pub worktree_name: String,
    /// The branch checked out there, which can have a name of its own.
    pub local: String,
    /// The pull request's branch, where the merge is pushed: `perf/avatar-loading`.
    pub branch: String,
    /// The branch it merges into: `main`.
    pub base: String,
    /// The remote both live on: `origin`.
    pub remote: String,
    pub number: u64,
    pub title: String,
}

impl Target {
    /// `origin/main`.
    pub fn base_ref(&self) -> String {
        format!("{}/{}", self.remote, self.base)
    }
}

/// One conflict in a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflict {
    pub hunk: Hunk,
    /// What it sits in: `fn refresh`, when a declaration encloses it.
    pub scope: Option<String>,
    /// Why the base changed these lines, when its history says.
    pub why: Option<Why>,
    pub resolution: Option<Resolution>,
    /// What stands in the file for it on disk, as last read or saved.
    pub disk: String,
    /// What the person has typed for it and not marked resolved yet.
    pub draft: Option<String>,
    /// What the person had for it when someone else changed it: theirs to put back or let go.
    pub yours: Option<String>,
}

impl Conflict {
    /// What stands in the file for it: its resolution, or its markers.
    pub fn text(&self) -> &str {
        self.resolution.as_ref().map_or(self.hunk.raw.as_str(), |r| r.text.as_str())
    }

    /// Resolved, seen by the person, and nothing of theirs waiting to be dealt with.
    pub fn settled(&self) -> bool {
        self.resolution.as_ref().is_some_and(|r| r.seen) && self.yours.is_none() && self.draft.is_none()
    }

    /// The person resolves it with `text`, which settles it.
    pub fn resolve(&mut self, text: String, by: By) {
        self.resolution = Some(Resolution { text, by, seen: true });
        self.draft = None;
        self.yours = None;
    }

    /// The text taking `side` gives.
    pub fn side(&self, side: Side) -> String {
        match side {
            Side::Yours => self.hunk.ours.clone(),
            Side::Base => self.hunk.theirs.clone(),
            Side::Both => ended(&self.hunk.ours) + &self.hunk.theirs,
        }
    }
}

/// `text` ending in a newline, unless it's empty.
pub fn ended(text: &str) -> String {
    if text.is_empty() || text.ends_with('\n') { text.to_owned() } else { format!("{text}\n") }
}

/// Which side to take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// The pull request's branch.
    Yours,
    /// The base: main.
    Base,
    /// Both, the branch's lines first.
    Both,
}

/// How a conflict was resolved, and by whom.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolution {
    /// What replaces the conflict's markers.
    pub text: String,
    pub by: By,
    /// The person has seen it: always, when it's theirs.
    pub seen: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum By {
    Side(Side),
    /// Written in the result pane.
    Hand,
    /// Written by the coding agent.
    Agent,
    /// Written by a lockfile's tool.
    Tool,
    /// Changed on disk by something else: an editor, say.
    Outside,
}

impl By {
    /// Whether the person resolved it, in this window.
    pub fn person(self) -> bool {
        matches!(self, By::Side(_) | By::Hand)
    }
}

/// Why the base changed a conflict's lines: the newest commit on it that did, since the branch
/// forked, and the pull request that commit came in with, if any.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Why {
    pub commit: String,
    pub subject: String,
    pub author: String,
    pub at: Timestamp,
    pub pull: Option<WhyPull>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WhyPull {
    pub number: u64,
    pub title: String,
    pub author: String,
    /// The first line of its description, when it has one.
    pub reason: Option<String>,
    /// When it was merged: its merge commit's date.
    pub merged: Option<Timestamp>,
}

/// A merge under way: what it began as, every conflicted file, and what else changed since.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Merge {
    pub began: Arc<Began>,
    pub files: Vec<File>,
    /// Conflicts with no text to show, still to resolve in a terminal.
    pub elsewhere: Vec<Elsewhere>,
    /// What isn't as git merged it, besides the conflicts.
    pub changes: Vec<Change>,
    /// Conflicted lockfiles, and how each can be written again.
    pub lockfiles: Vec<Rewrite>,
}

/// Something the person still has to look at before the merge can be committed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Todo {
    /// Conflict `n`, counting across files: open, not seen yet, or with an edit not settled.
    Conflict(usize),
    /// A file changed besides the conflicts, by its path.
    Change(String),
}

impl Merge {
    /// Every conflict, across files, in order: (file, conflict in it).
    pub fn all(&self) -> Vec<(usize, usize)> {
        self.files.iter().enumerate().flat_map(|(f, file)| (0..file.conflicts.len()).map(move |c| (f, c))).collect()
    }

    pub fn total(&self) -> usize {
        self.files.iter().map(|f| f.conflicts.len()).sum()
    }

    pub fn open(&self) -> usize {
        self.files.iter().map(File::open).sum()
    }

    /// Conflict `n`, counting across files.
    pub fn conflict(&self, n: usize) -> Option<(&File, &Conflict)> {
        let (f, c) = *self.all().get(n)?;
        Some((&self.files[f], &self.files[f].conflicts[c]))
    }

    pub fn conflict_mut(&mut self, n: usize) -> Option<&mut Conflict> {
        let (f, c) = *self.all().get(n)?;
        Some(&mut self.files[f].conflicts[c])
    }

    /// Finds again what changed around the conflicts: after a file is read, or chosen about.
    pub(super) fn look_beside(&mut self) {
        self.changes.retain(|c| !c.beside());
        self.changes.extend(self.files.iter().filter_map(Change::beside_conflicts));
    }

    pub fn change(&self, path: &str) -> Option<&Change> {
        self.changes.iter().find(|c| c.path == path)
    }

    /// What's left to look at: every conflict that isn't settled, from `from` on and wrapping
    /// around, then every other change not decided.
    pub fn todo(&self, from: usize) -> Vec<Todo> {
        let all = self.all();
        let n = all.len();
        let conflicts = (0..n).map(|i| (from + i) % n).filter(|&i| {
            let (f, c) = all[i];
            // What's to be said about the file itself is said beside its first conflict.
            !self.files[f].conflict_settled(c) || (c == 0 && !self.files[f].answered())
        });
        let changes = self.changes.iter().filter(|c| c.choice.is_none());
        conflicts.map(Todo::Conflict).chain(changes.map(|c| Todo::Change(c.path.clone()))).collect()
    }

    /// Whether the person has seen and chosen everything a commit would hold.
    pub fn decided(&self) -> bool {
        self.elsewhere.is_empty() && self.todo(0).is_empty() && self.files.iter().all(File::accepted)
    }
}
