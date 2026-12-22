//! A repository's checkouts: the main one and every worktree (`git worktree list`), each with
//! its branch and state: what's uncommitted or conflicted, what's not pushed, how far behind it
//! is, and when it was last edited. One that can't be read says so, and the rest read on.

use std::path::{Path, PathBuf};

use jiff::Timestamp;

pub use listing::Midway;

use super::rules::Tone;
use super::tracking::{Config, Tracking};
use crate::env::Env;
use crate::git::{self, GitError};
use crate::repo;
use listing::Listed;

mod listing;

/// One checkout of a repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Worktree {
    pub path: PathBuf,
    /// Its folder's name: `sidebar-resize`.
    pub name: String,
    /// The repository's own checkout, not one `git worktree add` made.
    pub main: bool,
    /// Its branch, or the one a rebase or bisect here goes back to. None when it's on no branch.
    pub branch: Option<String>,
    /// What it's in the middle of. Its HEAD isn't on `branch` until that ends.
    pub midway: Option<Midway>,
    pub head: Option<String>,
    /// Why it can't be read: its folder is on a drive that isn't here, say. Then git knows only
    /// its branch and its commit.
    pub unavailable: Option<String>,
    /// HEAD's subject, when the branch has commits the base doesn't: what the work is.
    pub subject: Option<String>,
    /// The branch it's set to follow.
    pub upstream: Option<Tracking>,
    /// Where `git push` sends its branch, or None when git would refuse or ask.
    pub push: Option<Tracking>,
    /// Files with uncommitted changes, and of those, the conflicted ones.
    pub changed: u32,
    pub conflicted: u32,
    /// Commits in no remote branch: they exist only here.
    pub unpushed: u32,
    /// Commits its upstream has that it doesn't.
    pub behind: u32,
    /// Commits the base branch (`origin/main`) has that it doesn't.
    pub behind_base: u32,
    /// When it was last edited: its newest uncommitted file, else its newest commit.
    pub edited: Option<Timestamp>,
}

impl Worktree {
    /// Its colour: red when it's conflicted (here, or its pull request with the base) or behind
    /// its upstream, amber with uncommitted changes or in the middle of something, green when
    /// clean.
    pub fn tone(&self, pull_conflicts: bool) -> Tone {
        if self.unavailable.is_some() {
            Tone::Quiet
        } else if self.conflicted > 0 || pull_conflicts || self.behind > 0 {
            Tone::Bad
        } else if self.changed > 0 || self.midway.is_some() {
            Tone::Warn
        } else {
            Tone::Good
        }
    }

    /// Its state in a few words: `clean · 31 behind main`, `±3 files uncommitted`,
    /// `clean · 2 unpushed`, `2 conflicted files`, `rebasing · 1 conflicted file`,
    /// `unavailable · its folder isn't there`.
    pub fn state(&self, base: &str) -> String {
        self.state_against(base, Some(self.behind_base))
    }

    /// [`Worktree::state`] against another base, which has `behind` commits this checkout
    /// doesn't: the base of the pull request it's for. Without them (git here doesn't have that
    /// base), it says nothing about the base.
    pub fn state_against(&self, base: &str, behind: Option<u32>) -> String {
        if let Some(why) = &self.unavailable {
            return format!("unavailable · {why}");
        }
        let files = self.files(base, behind);
        match self.midway {
            Some(Midway::Rebase) => format!("rebasing · {files}"),
            Some(Midway::Bisect) => format!("bisecting · {files}"),
            None => files,
        }
    }

    fn files(&self, base: &str, behind: Option<u32>) -> String {
        if self.conflicted > 0 {
            return plural(self.conflicted, "conflicted file", "conflicted files");
        }
        if self.changed > 0 {
            return format!("±{} uncommitted", plural(self.changed, "file", "files"));
        }
        let sync = if self.unpushed > 0 {
            format!("{} unpushed", self.unpushed)
        } else if self.behind > 0 {
            format!("{} to pull", self.behind)
        } else {
            match behind {
                Some(0) => "up to date".to_owned(),
                Some(n) => format!("{n} behind {base}"),
                None => return "clean".to_owned(),
            }
        };
        format!("clean · {sync}")
    }
}

fn plural(n: u32, one: &str, many: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {many}") }
}

/// The repository's checkouts, the main one first, read against `base` (`origin/main`). The ones
/// whose folder is gone for good are left out.
pub fn list(env: &Env, repo: &Path, base: &str) -> Result<Vec<Worktree>, GitError> {
    let listed = listing::read(env, repo)?;
    let underway = listing::underway(env, repo)?;
    let has_base = git::run(env, repo, &["rev-parse", "--verify", "--quiet", base]).is_ok();
    let config = Config::read(env, repo)?;
    let checkouts = listed.into_iter().filter(|l| !l.prunable).map(|l| {
        let mut w = read(env, &l, has_base.then_some(base));
        if w.branch.is_none()
            && let Some(u) = underway.iter().find(|u| u.is_in(&l))
        {
            (w.branch, w.midway) = (Some(u.branch.clone()), Some(u.what));
        }
        if let Some(branch) = &w.branch {
            (w.upstream, w.push) = (config.upstream(branch), config.push(branch));
        }
        w
    });
    Ok(checkouts.collect())
}

/// The branches in use in a repository's checkouts, which git won't delete.
pub(crate) struct InUse(Vec<(String, PathBuf)>);

impl InUse {
    /// Git counts a checkout whose folder is gone too, until it forgets it.
    pub fn read(env: &Env, repo: &Path) -> Result<InUse, GitError> {
        let listed = listing::read(env, repo)?;
        let mut all = Vec::new();
        for u in listing::underway(env, repo)? {
            let at = listed.iter().find(|l| u.is_in(l)).map_or(repo, |l| &l.path);
            all.extend([u.branch].into_iter().chain(u.moves).map(|b| (b, at.to_path_buf())));
        }
        all.extend(listed.into_iter().filter_map(|l| Some((l.branch?, l.path))));
        Ok(InUse(all))
    }

    /// The checkout `branch` is in use in: it's on it, or a rebase or a bisect there goes back to
    /// it or moves it.
    pub fn by(&self, branch: &str) -> Option<&Path> {
        self.0.iter().find(|(b, _)| b == branch).map(|(_, path)| path.as_path())
    }
}

/// `l` with what git says in its folder, or why it can't.
fn read(env: &Env, l: &Listed, base: Option<&str>) -> Worktree {
    let path = l.path.as_path();
    let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
    let known = Worktree {
        path: l.path.clone(),
        name,
        main: l.main,
        branch: l.branch.clone(),
        midway: None,
        head: l.head.clone(),
        unavailable: None,
        subject: None,
        upstream: None,
        push: None,
        changed: 0,
        conflicted: 0,
        unpushed: 0,
        behind: 0,
        behind_base: 0,
        edited: None,
    };
    let status = if !path.is_dir() {
        Err("its folder isn't there".to_owned())
    } else if !l.main && !path.join(".git").exists() {
        // Say, where a drive goes when it's plugged in. Git would read whatever repository that
        // folder is inside of.
        Err("its folder has no checkout in it".to_owned())
    } else {
        repo::status(env, path).map_err(|e| match e {
            GitError::Failed { stderr, .. } => format!("git can't read it: {stderr}"),
            other => other.to_string(),
        })
    };
    let st = match status {
        Ok(st) => st,
        Err(why) => {
            let lock = match l.locked.as_deref() {
                None => String::new(),
                Some("") => " (locked)".to_owned(),
                Some(reason) => format!(" (locked: {reason})"),
            };
            let why = format!("{why}{lock}").split_whitespace().collect::<Vec<_>>().join(" ");
            return Worktree { unavailable: Some(why), ..known };
        }
    };
    let count =
        |args: &[&str]| -> u32 { git::run(env, path, args).ok().and_then(|n| n.trim().parse().ok()).unwrap_or(0) };
    let has_head = st.head.is_some();
    let unpushed = if has_head { count(&["rev-list", "--count", "HEAD", "--not", "--remotes"]) } else { 0 };
    let (behind_base, own) = match base {
        Some(b) if has_head => (
            count(&["rev-list", "--count", &format!("HEAD..{b}")]),
            count(&["rev-list", "--count", &format!("{b}..HEAD")]),
        ),
        _ => (0, u32::from(has_head)),
    };
    let subject = if own > 0 {
        git::run(env, path, &["log", "-1", "--format=%s"]).ok().map(|s| s.trim().to_owned())
    } else {
        None
    };
    Worktree {
        branch: l.branch.clone().or(st.branch),
        head: st.head,
        subject,
        changed: st.changed,
        conflicted: st.conflicted,
        unpushed,
        behind: st.behind,
        behind_base,
        edited: edited(env, path, st.changed > 0, has_head),
        ..known
    }
}

/// When the checkout was last edited: the newest modification among its uncommitted files, or
/// its newest commit's date when everything is committed.
fn edited(env: &Env, path: &Path, dirty: bool, has_head: bool) -> Option<Timestamp> {
    if dirty && let Ok(out) = git::run(env, path, &["status", "--porcelain=v1", "-z", "--untracked-files=all"]) {
        let newest = changed_files(&out)
            .into_iter()
            .filter_map(|f| std::fs::metadata(path.join(f)).ok()?.modified().ok())
            .filter_map(|t| Timestamp::try_from(t).ok())
            .max();
        if newest.is_some() {
            return newest;
        }
    }
    if !has_head {
        return None;
    }
    git::run(env, path, &["log", "-1", "--format=%ct"])
        .ok()
        .and_then(|t| t.trim().parse::<i64>().ok())
        .and_then(|t| Timestamp::from_second(t).ok())
}

/// The files in `git status --porcelain=v1 -z`, whose entries are `XY path`. A renamed or copied
/// one has its original path after it, with no `XY`, which isn't a file that changed.
fn changed_files(status: &str) -> Vec<&str> {
    let mut entries = status.split('\0');
    let mut files = Vec::new();
    while let Some(entry) = entries.next() {
        files.extend(entry.get(3..));
        if entry.bytes().take(2).any(|state| matches!(state, b'R' | b'C')) {
            entries.next();
        }
    }
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_renames_original_path_isnt_a_changed_file() {
        let out = "R  guide.md\0my-notes.md\0 M a b.rs\0 C copy.rs\0src.rs\0?? new.rs\0";
        assert_eq!(changed_files(out), ["guide.md", "a b.rs", "copy.rs", "new.rs"]);
        assert_eq!(changed_files(""), Vec::<&str>::new());
    }

    fn clean() -> Worktree {
        Worktree {
            path: PathBuf::from("/w"),
            name: "w".to_owned(),
            main: false,
            branch: Some("b".to_owned()),
            midway: None,
            unavailable: None,
            push: None,
            head: Some("h".to_owned()),
            subject: None,
            upstream: Some(super::Tracking::Origin("b".to_owned())),
            changed: 0,
            conflicted: 0,
            unpushed: 0,
            behind: 0,
            behind_base: 0,
            edited: None,
        }
    }

    #[test]
    fn a_worktree_is_red_when_conflicted_or_behind_amber_when_dirty_and_green_when_clean() {
        let w = clean();
        assert_eq!((w.tone(false), w.state("main").as_str()), (Tone::Good, "clean · up to date"));
        assert_eq!(w.tone(true), Tone::Bad, "its pull request conflicts with the base");
        let w = Worktree { behind_base: 31, ..clean() };
        assert_eq!((w.tone(false), w.state("main").as_str()), (Tone::Good, "clean · 31 behind main"));
        // Against a stacked pull request's base instead, and one git here doesn't have.
        assert_eq!(w.state_against("feat/tokens", Some(1)), "clean · 1 behind feat/tokens");
        assert_eq!(w.state_against("release/2.0", None), "clean");
        let w = Worktree { behind: 2, ..clean() };
        assert_eq!((w.tone(false), w.state("main").as_str()), (Tone::Bad, "clean · 2 to pull"));
        let w = Worktree { unpushed: 2, behind_base: 9, ..clean() };
        assert_eq!((w.tone(false), w.state("main").as_str()), (Tone::Good, "clean · 2 unpushed"));
        let w = Worktree { changed: 3, ..clean() };
        assert_eq!((w.tone(false), w.state("main").as_str()), (Tone::Warn, "±3 files uncommitted"));
        let w = Worktree { changed: 3, conflicted: 2, ..clean() };
        assert_eq!((w.tone(false), w.state("main").as_str()), (Tone::Bad, "2 conflicted files"));
        let w = Worktree { midway: Some(Midway::Rebase), ..clean() };
        assert_eq!((w.tone(false), w.state("main").as_str()), (Tone::Warn, "rebasing · clean · up to date"));
        let w = Worktree { unavailable: Some("its folder isn't there".to_owned()), ..clean() };
        assert_eq!((w.tone(true), w.state("main").as_str()), (Tone::Quiet, "unavailable · its folder isn't there"));
    }
}
