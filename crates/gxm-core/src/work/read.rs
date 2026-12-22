//! Reading a repository's work: its checkouts from git ([`Local`], quick, no network), its open
//! pull requests from the provider with what git adds to them ([`Open`]), and the two put
//! together ([`Work`]). Every call blocks, so the app makes them off the UI thread.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use jiff::Timestamp;

use super::conflicts::{self, Conflict};
use super::rules::{self, Entry};
use super::tracking::Tracking;
use super::worktree::{self, Worktree};
use crate::env::Env;
use crate::forge::model::{Mergeable, Pull, PullSummary, User};
use crate::forge::{Forge, ForgeError};
use crate::git::{self, GitError};
use crate::tidy;

/// What git alone says: the default branch and every checkout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Local {
    pub repo: PathBuf,
    /// The default branch's name: `main`.
    pub base: String,
    /// The full remote-tracking ref, or the local branch ref without a fetched copy.
    pub base_ref: String,
    pub worktrees: Vec<Worktree>,
}

/// The branch a pull request merges into, as the provider names it and as git here has it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Base {
    /// `main`, or the branch of the pull request it's stacked on.
    pub name: String,
    /// Its copy fetched from `origin`, `refs/remotes/origin/main`, or None until it's fetched.
    pub here: Option<String>,
}

impl Base {
    /// `pull`'s base, looked for in what's been fetched from `origin`.
    pub fn of(env: &Env, repo: &Path, pull: &PullSummary) -> Base {
        let copy = format!("refs/remotes/origin/{}", pull.base_ref);
        let fetched = git::run(env, repo, &["rev-parse", "--verify", "--quiet", &format!("{copy}^{{commit}}")]).is_ok();
        Base { name: pull.base_ref.clone(), here: fetched.then_some(copy) }
    }
}

/// What the provider says, and what git works out from it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Open {
    pub viewer: User,
    /// Open pull requests in full, drafts included.
    pub pulls: Vec<Pull>,
    /// The worktrees' branches that a merged or closed pull request came from, or why that
    /// couldn't be asked.
    pub branches: Result<Vec<String>, String>,
    /// For each pull request that conflicts with its base: in what, and since which merge.
    pub conflicts: HashMap<u64, Conflict>,
    /// Lines added and removed since it forked from its base, when git here has both.
    pub stats: HashMap<u64, (u32, u32)>,
    /// For each pull request checked out here, the commits its base has that the checkout
    /// doesn't, when git here has the base.
    pub behind: HashMap<u64, u32>,
}

/// A repository's work, as the list shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Work {
    pub local: Local,
    /// None until the provider answers, or without one.
    pub open: Option<Open>,
    pub entries: Vec<Entry>,
}

/// One local checkout at the exact head of a PR in this repository. The branch
/// checked out here can have a different name from the one to update on origin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PushTarget<'a> {
    pub checkout: &'a Worktree,
    pub local_branch: &'a str,
    pub remote_branch: &'a str,
    pub head: &'a str,
}

impl Local {
    pub fn read(env: &Env, repo: &Path) -> Result<Local, GitError> {
        let base = tidy::default_branch(env, repo);
        let remote = format!("refs/remotes/origin/{base}");
        let has_remote = git::run(env, repo, &["rev-parse", "--verify", "--quiet", &remote]).is_ok();
        let base_ref = if has_remote { remote } else { format!("refs/heads/{base}") };
        let worktrees = worktree::list(env, repo, &base_ref)?;
        Ok(Local { repo: repo.to_path_buf(), base, base_ref, worktrees })
    }

    /// The worktrees that can be waiting for a pull request, with when each was last edited: not
    /// the main checkout, one on the default branch, or one that can't be read.
    pub(super) fn proposable(&self) -> impl Iterator<Item = (&Worktree, Timestamp)> {
        let own_branch = |w: &&Worktree| w.branch.as_ref().is_some_and(|b| *b != self.base);
        self.worktrees.iter().filter(|w| !w.main).filter(own_branch).filter_map(|w| Some((w, w.edited?)))
    }
}

impl Open {
    /// Asks `forge` for the viewer and the open pull requests, then git for their conflicts,
    /// sizes and checkouts, each against its own base. The provider is asked only about what's
    /// here, however long the repository's history: which worktrees' branches a pull request
    /// came from, and which pull requests merged the changes the conflicts came from.
    pub fn read(env: &Env, local: &Local, forge: &dyn Forge) -> Result<Open, ForgeError> {
        let viewer = forge.viewer()?;
        let pulls = forge.open_pulls()?;
        let open: Vec<&str> = pulls.iter().filter_map(|p| p.summary.local_branch()).collect();
        let own = local.proposable().filter_map(|(w, _)| local.on_origin(w, &pulls));
        let unopened: Vec<&str> = own.filter(|b| !open.contains(b)).collect();
        let branches = match unopened.as_slice() {
            [] => Ok(Vec::new()),
            // A fork's are asked of another repository, which may be closed to this token. That
            // doesn't take the rest away.
            unopened => forge.proposed(unopened).map_err(|e| e.to_string()),
        };
        let repo = &local.repo;
        let mut conflicts = HashMap::new();
        let mut suspects: HashMap<u64, Vec<String>> = HashMap::new();
        let mut stats = HashMap::new();
        let mut behind = HashMap::new();
        for p in &pulls {
            let (n, base, head) = (p.summary.number, Base::of(env, repo, &p.summary), &p.summary.head_sha);
            if p.mergeable == Mergeable::Conflicts {
                let conflict = conflicts::find(env, repo, &base, head);
                suspects.insert(n, conflicts::suspects(env, repo, &base, head, &conflict.files));
                conflicts.insert(n, conflict);
            }
            let Some(here) = &base.here else { continue };
            if let Ok(out) = git::run(env, repo, &["diff", "--shortstat", &format!("{here}...{head}")]) {
                stats.insert(n, shortstat(&out));
            }
            // Asked here, not in the checkout, whose folder may not be.
            if let Some(at) = local.tracking(&p.summary, &pulls).and_then(|w| w.head.as_ref())
                && let Ok(out) = git::run(env, repo, &["rev-list", "--count", &format!("{at}..{here}")])
                && let Ok(count) = out.trim().parse()
            {
                behind.insert(n, count);
            }
        }
        let mut asked: Vec<&str> = suspects.values().flatten().map(String::as_str).collect();
        asked.sort_unstable();
        asked.dedup();
        if !asked.is_empty() {
            let landed = forge.landed_by(&asked)?;
            for (n, commits) in &suspects {
                if let Some(c) = conflicts.get_mut(n) {
                    c.since = commits.iter().find_map(|commit| landed.get(commit)).copied();
                }
            }
        }
        Ok(Open { viewer, pulls, branches, conflicts, stats, behind })
    }

    pub fn pull(&self, number: u64) -> Option<&Pull> {
        self.pulls.iter().find(|p| p.summary.number == number)
    }
}

impl Work {
    /// The list from what's known so far.
    pub fn new(mut local: Local, open: Option<Open>) -> Work {
        let entries = match &open {
            Some(o) => {
                // A checkout can track its parent even after its own PR is up. If GitHub
                // already has this exact commit, there's nothing to pull or push.
                for i in 0..local.worktrees.len() {
                    let w = &local.worktrees[i];
                    if o.pulls
                        .iter()
                        .any(|p| w.head.as_ref() == Some(&p.summary.head_sha) && local.tracks(w, &p.summary, &o.pulls))
                    {
                        local.worktrees[i].behind = 0;
                        local.worktrees[i].unpushed = 0;
                    }
                }
                rules::entries(Some(&o.viewer.login), &o.pulls, o.branches.as_deref().ok(), &local)
            }
            None => rules::entries(None, &[], None, &local),
        };
        Work { local, open, entries }
    }

    /// Reads it all, asking `forge` when there is one.
    pub fn read(env: &Env, repo: &Path, forge: Option<&dyn Forge>) -> Result<Work, String> {
        let local = Local::read(env, repo).map_err(|e| e.to_string())?;
        let open = match forge {
            Some(f) => Some(Open::read(env, &local, f).map_err(|e| format!("{}: {e}", f.provider().name()))?),
            None => None,
        };
        Ok(Work::new(local, open))
    }

    pub fn pull(&self, number: u64) -> Option<&Pull> {
        self.open.as_ref()?.pull(number)
    }

    /// The open pull request this checkout tracks, unless its branch is open into two bases.
    pub fn for_checkout(&self, checkout: &Worktree) -> Option<&Pull> {
        let pulls = &self.open.as_ref()?.pulls;
        let mut from = pulls.iter().filter(|p| self.local.tracks(checkout, &p.summary, pulls));
        let pull = from.next()?;
        from.next().is_none().then_some(pull)
    }

    /// The checkout on `pull`'s branch, if there is one, and its state against the pull
    /// request's own base: `clean · 1 behind feat/tokens` for one stacked on feat/tokens.
    pub fn checkout(&self, pull: &Pull) -> Option<(&Worktree, String)> {
        let w = self.local.tracking(&pull.summary, &self.open.as_ref()?.pulls)?;
        let behind = self.open.as_ref().and_then(|o| o.behind.get(&pull.summary.number)).copied();
        Some((w, w.state_against(&pull.summary.base_ref, behind)))
    }

    /// A same-repository destination for a reviewed change. The writer must still
    /// check the branch and commit again before editing, and the remote head on push.
    pub fn push_target(&self, number: u64) -> Result<PushTarget<'_>, &'static str> {
        let open = self.open.as_ref().ok_or("Refresh the pull requests first.")?;
        let pull = open.pull(number).ok_or("Refresh the pull request first.")?;
        let remote_branch = pull.summary.local_branch().ok_or("Only branches in this repository can be updated.")?;
        let checkout = self
            .local
            .tracking(&pull.summary, &open.pulls)
            .ok_or("Open a single checkout of this pull request first.")?;
        if checkout.unavailable.is_some() {
            return Err("This pull request's checkout isn't available here.");
        }
        if checkout.midway.is_some() {
            return Err("Finish the rebase or the bisect in this pull request's checkout first.");
        }
        if matches!(checkout.upstream, Some(Tracking::Pull(_))) || self.for_checkout(checkout).is_none() {
            return Err("This checkout doesn't identify a unique branch on origin.");
        }
        // Where git says nothing, the branch it follows stands.
        if checkout.push.as_ref().is_some_and(|to| *to != Tracking::Origin(remote_branch.to_owned())) {
            return Err("Git is set to push this checkout's branch somewhere else.");
        }
        let local_branch = checkout.branch.as_deref().ok_or("Check out the branch first.")?;
        let head = pull.summary.head_sha.as_str();
        if head.is_empty() || checkout.head.as_deref() != Some(head) {
            return Err("Bring the checkout and the pull request to the same commit first.");
        }
        Ok(PushTarget { checkout, local_branch, remote_branch, head })
    }

    /// The conflicts git found for pull request `number`.
    pub fn conflict(&self, number: u64) -> Option<&Conflict> {
        self.open.as_ref()?.conflicts.get(&number)
    }

    /// How many rows each section has.
    pub fn count(&self, section: rules::Section) -> usize {
        self.entries.iter().filter(|e| e.section == section).count()
    }
}

/// ` 3 files changed, 184 insertions(+), 22 deletions(-)` → (184, 22).
fn shortstat(out: &str) -> (u32, u32) {
    let mut added = 0;
    let mut removed = 0;
    for part in out.split(',') {
        let mut words = part.split_whitespace();
        let (Some(n), Some(what)) = (words.next().and_then(|n| n.parse().ok()), words.next()) else { continue };
        if what.starts_with("insertion") {
            added = n;
        } else if what.starts_with("deletion") {
            removed = n;
        }
    }
    (added, removed)
}

#[cfg(test)]
mod tests {
    #[test]
    fn shortstat_reads_added_and_removed_lines() {
        assert_eq!(super::shortstat(" 3 files changed, 184 insertions(+), 22 deletions(-)\n"), (184, 22));
        assert_eq!(super::shortstat(" 1 file changed, 1 insertion(+)\n"), (1, 0));
        assert_eq!(super::shortstat(""), (0, 0));
    }
}
