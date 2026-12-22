//! What a merge began as: the branch, the commit it was on, the base's commit merged in, and
//! what git itself made of the two. Everything after is measured against it, so nothing is
//! committed that git or the person didn't put there, and no other merge is ever taken for this
//! one. It's kept in the worktree's git folder, so a merge outlives the app.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::Target;
use super::index::{self, Entry, Index};
use crate::env::Env;

/// Where the record is kept, in the worktree's git folder.
const FILE: &str = "gxm-merge.json";

/// Why the merge wasn't carried on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refused {
    /// What's in the worktree isn't the merge this began as any more. Nothing was touched.
    Gone(String),
    /// Something isn't as the person last saw it. Nothing was committed: show it to them first.
    Unseen(String),
    /// Git wouldn't, and what it said.
    Git(String),
}

impl Refused {
    pub fn why(&self) -> &str {
        match self {
            Refused::Gone(why) | Refused::Unseen(why) | Refused::Git(why) => why,
        }
    }
}

/// A conflicted file the window shows, as git left it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Marked {
    pub path: String,
    /// With git's markers.
    pub text: String,
    /// Whether our side, and theirs, end without a newline: git's markers can't say so.
    pub bare: (bool, bool),
}

/// A conflict the window can't show: it's resolved in a terminal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Elsewhere {
    pub path: String,
    /// `main deleted it, this branch changed it`.
    pub why: String,
    /// What git left on disk.
    pub left: Option<Entry>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Began {
    /// The branch merged into: `perf/avatar-loading`.
    pub branch: String,
    /// What was merged into it: `origin/main`.
    pub base: String,
    /// HEAD before the merge, which aborting returns to.
    pub head: String,
    /// The base's commit merged in.
    pub base_commit: String,
    /// The remote the branch is pushed to.
    pub remote: String,
    /// The commits that go with the push besides the merge: made here, never pushed.
    pub unpushed: Vec<String>,
    /// What git staged by itself, and each conflict's sides.
    pub index: Index,
    /// The files git merged by itself and left on disk unlike what it staged: a submodule it
    /// moved on without checking it out, a file its own rules would store another way.
    pub apart: BTreeMap<String, Option<Entry>>,
    /// The files that were there already without git tracking them.
    pub untracked: BTreeSet<String>,
    pub marked: Vec<Marked>,
    pub elsewhere: Vec<Elsewhere>,
}

/// Where a worktree is now.
pub struct Here {
    pub git_dir: PathBuf,
    pub head: String,
    /// None when no branch is checked out.
    pub branch: Option<String>,
    /// What's being merged, when something is.
    pub merging: Vec<String>,
}

impl Here {
    pub fn read(env: &Env, dir: &Path) -> Result<Here, String> {
        let out = index::say(env, dir, &["rev-parse", "--absolute-git-dir", "HEAD", "--symbolic-full-name", "HEAD"])?;
        let mut lines = out.lines();
        let (Some(git_dir), Some(head), Some(full)) = (lines.next(), lines.next(), lines.next()) else {
            return Err(format!("couldn't tell where {} is: {out:?}", dir.display()));
        };
        let git_dir = PathBuf::from(git_dir);
        // Read as a file: `rev-parse MERGE_HEAD` names only the first of several.
        let merging = match std::fs::read_to_string(git_dir.join("MERGE_HEAD")) {
            Ok(text) => text.lines().map(|l| l.trim().to_owned()).filter(|l| !l.is_empty()).collect(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(format!("couldn't read MERGE_HEAD: {e}")),
        };
        let branch = full.strip_prefix("refs/heads/").map(str::to_owned);
        Ok(Here { git_dir, head: head.to_owned(), branch, merging })
    }

    /// What's checked out, in words.
    pub fn branch_name(&self) -> &str {
        self.branch.as_deref().unwrap_or("no branch")
    }
}

impl Began {
    /// The merge that began here, when one did and it's kept.
    pub fn load(git_dir: &Path) -> Option<Began> {
        serde_json::from_str(&std::fs::read_to_string(git_dir.join(FILE)).ok()?).ok()
    }

    pub fn keep(&self, git_dir: &Path) -> Result<(), String> {
        let text = serde_json::to_string(self).map_err(|e| e.to_string())?;
        std::fs::write(git_dir.join(FILE), text).map_err(|e| format!("couldn't keep what the merge began as: {e}"))
    }

    /// The merge is over.
    pub fn forget(git_dir: &Path) {
        std::fs::remove_file(git_dir.join(FILE)).ok();
    }

    /// Whether the merge under way `now` is this one.
    pub fn is(&self, now: &Here) -> bool {
        now.branch.as_deref() == Some(self.branch.as_str())
            && now.head == self.head
            && now.merging == [self.base_commit.as_str()]
    }

    /// Whether this merge was given up elsewhere, and the branch is back where it was.
    pub fn undone(&self, now: &Here) -> bool {
        now.branch.as_deref() == Some(self.branch.as_str()) && now.head == self.head && now.merging.is_empty()
    }

    /// Where the worktree is, which must still be in the middle of this very merge.
    pub fn check(&self, env: &Env, target: &Target) -> Result<Here, Refused> {
        let now = Here::read(env, &target.worktree).map_err(Refused::Git)?;
        if self.is(&now) {
            return Ok(now);
        }
        let name = &target.worktree_name;
        let what = if now.branch.as_deref() != Some(self.branch.as_str()) {
            format!("{name} has {} checked out now, not {}", now.branch_name(), self.branch)
        } else if self.undone(&now) {
            format!("The merge of {} is no longer under way in {name}: it was given up somewhere else", self.base)
        } else if now.head != self.head {
            format!("{} has a new commit since this merge began", self.branch)
        } else {
            format!("Another merge is under way in {name} now")
        };
        Err(Refused::Gone(format!("{what}. This window left everything as it is.")))
    }
}
