//! The git of resolving: the merge begun ([`begin`]), what's resolved saved and what changed
//! since found ([`sync`]), then the merge committed ([`commit`]) and exactly that commit pushed
//! ([`push`]), or the merge aborted ([`abort`]). Each first makes sure the worktree is still in
//! the middle of the merge it began, and that nothing goes in, or away, that the person hasn't
//! seen.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Arc;

use super::began::{Began, Elsewhere, Here, Refused};
use super::changes::{self, Change, Choice, Look};
use super::index::{self, Entry, Index, Scratch, Slot};
use super::lockfile;
use super::{By, File, Gone, Merge, Target, WhyPull, disk, start, why};
use crate::env::Env;
use crate::forge::Forge;
use crate::forge::local;
use crate::forge::model::PullSummary;
use crate::git;

/// Fetches `target`'s base and merges it into the worktree, stopping before the commit; or,
/// when that merge was begun here and is still under way, picks it up. `forge` names the pull
/// requests behind the base's changes.
pub fn begin(env: &Env, target: &Target, forge: Option<&dyn Forge>) -> Result<Merge, String> {
    let dir = &target.worktree;
    let began = start::start(env, target)?;
    let files: Vec<File> = began.marked.iter().map(File::of).collect();
    let mut merge = Merge { files, began: Arc::new(began), ..Merge::default() };
    merge.lockfiles = lockfile::offers(env, &merge);
    explain(env, target, &mut merge, forge);
    // Picked up again, files may have been resolved since.
    for f in &mut merge.files {
        match disk::read(env, dir, &f.path)? {
            Some(text) => *f = f.reconcile(&text, By::Outside),
            None => f.gone = Gone::Asked,
        }
    }
    let git_dir = Here::read(env, dir)?.git_dir;
    let look = changes::look(env, dir, &git_dir, &merge)?;
    (merge.elsewhere, merge.changes) = (look.elsewhere, look.changes);
    merge.look_beside();
    Ok(merge)
}

/// What became of a file when it was to be saved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Saved {
    /// It's on disk as it was resolved: the file, as saved.
    Yes(File),
    /// Someone else changed it since it was last read, so nothing was written: this is it now.
    Changed(String),
    /// Someone else deleted it.
    Gone,
    /// It couldn't be read or written, and why.
    Failed(String),
}

/// The worktree after a save.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Synced {
    /// As in [`Merge::files`].
    pub files: Vec<Saved>,
    pub elsewhere: Vec<Elsewhere>,
    pub changes: Vec<Change>,
}

/// Saves each file as it now stands, unless someone else changed it meanwhile, and looks at what
/// else in the worktree changed since the merge began.
pub fn sync(env: &Env, target: &Target, merge: &Merge) -> Result<Synced, Refused> {
    let now = merge.began.check(env, target)?;
    let files = merge.files.iter().map(|f| save(env, &target.worktree, f)).collect();
    let look = changes::look(env, &target.worktree, &now.git_dir, merge).map_err(Refused::Git)?;
    Ok(Synced { files, elsewhere: look.elsewhere, changes: look.changes })
}

fn save(env: &Env, dir: &Path, f: &File) -> Saved {
    let wrote = || Saved::Yes(f.clone());
    let write = || disk::write(env, dir, &f.path, &f.render()).map_or_else(Saved::Failed, |()| wrote());
    match disk::read(env, dir, &f.path) {
        Err(why) => Saved::Failed(why),
        Ok(None) if f.gone == Gone::Back => write(),
        Ok(None) => Saved::Gone,
        Ok(Some(text)) if text != f.on_disk() || f.gone == Gone::Yes => Saved::Changed(text),
        Ok(Some(_)) if f.saved() => wrote(),
        Ok(Some(_)) => write(),
    }
}

/// The merge, committed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Committed {
    pub commit: String,
    /// What it holds that the person didn't see: a hook changed it on its way in. It's only
    /// pushed once they have.
    pub unseen: Vec<Change>,
}

/// Commits the merge, with git's own message: what git merged by itself, each conflict as the
/// person resolved it, and the other changes they chose to take. Anything else in the way is
/// refused, and stays as it is.
pub fn commit(env: &Env, target: &Target, merge: &Merge) -> Result<Committed, Refused> {
    let dir = &target.worktree;
    let now = merge.began.check(env, target)?;
    if !merge.decided() {
        return Err(Refused::Unseen("There's more to look at before the merge can be committed.".to_owned()));
    }
    // Read on both sides of the look, so what it saw of each file is what the person did.
    as_resolved(env, dir, merge)?;
    let look = changes::look(env, dir, &now.git_dir, merge).map_err(Refused::Git)?;
    as_resolved(env, dir, merge)?;
    if let Some(e) = look.elsewhere.first() {
        return Err(Refused::Unseen(format!("{} still conflicts: {}.", e.path, e.why)));
    }
    let want = wanted(merge, &look)?;
    let differs = want.iter().filter(|(p, e)| match look.index.get(*p) {
        Some(Slot::Merged(staged)) => e.as_ref() != Some(staged),
        Some(Slot::Conflicted(_)) => true,
        None => e.is_some(),
    });
    index::put(env, dir, None, differs.map(|(p, e)| (p.as_str(), e.as_ref()))).map_err(Refused::Git)?;
    // Set by id alone, the files staged look changed to a hook until git looks at them.
    index::say(env, dir, &["update-index", "-q", "--refresh"]).ok();
    let mut expected = Index::clone(&merge.began.index);
    for (path, entry) in want {
        match entry {
            Some(e) => expected.insert(path, Slot::Merged(e)),
            None => expected.remove(&path),
        };
    }
    if index::read(env, dir, None).map_err(Refused::Git)? != expected {
        return Err(Refused::Unseen("Something staged a file just now: look again, then commit.".to_owned()));
    }
    let tree = index::say(env, dir, &["write-tree"]).map_err(Refused::Git)?;
    // Without an editor git would leave its notes to the person ("# Conflicts:") in the message.
    index::say(env, dir, &["commit", "--no-edit", "--cleanup=strip", "--quiet"])
        .map_err(|e| Refused::Git(format!("The merge isn't committed: {e}")))?;
    let made = index::say(env, dir, &["rev-list", "--parents", "--max-count=1", "HEAD"]).map_err(Refused::Git)?;
    let ids: Vec<&str> = made.split(' ').collect();
    let [commit, head, base] = ids[..] else {
        return Err(Refused::Gone(format!("The commit isn't a merge any more: a hook changed it to {made}.")));
    };
    if (head, base) != (merge.began.head.as_str(), merge.began.base_commit.as_str()) {
        return Err(Refused::Gone(format!("{} moved as the merge was committed.", target.branch)));
    }
    Began::forget(&now.git_dir);
    let unseen = changes::added(env, dir, &tree, commit).map_err(Refused::Git)?;
    Ok(Committed { commit: commit.to_owned(), unseen })
}

/// Every conflicted file on disk is as the person resolved it.
fn as_resolved(env: &Env, dir: &Path, merge: &Merge) -> Result<(), Refused> {
    for f in &merge.files {
        let on_disk = disk::read(env, dir, &f.path).map_err(Refused::Unseen)?;
        let want = (f.gone != Gone::Yes).then(|| f.render());
        if on_disk != want {
            return Err(Refused::Unseen(format!("{} changed on disk since you looked at it.", f.path)));
        }
    }
    Ok(())
}

/// What each path the merge takes from the person should be staged as; None takes it out.
fn wanted(merge: &Merge, look: &Look) -> Result<BTreeMap<String, Option<Entry>>, Refused> {
    let mut want = BTreeMap::new();
    for f in &merge.files {
        let entry = index::entry(&look.disk, &f.path).filter(|_| f.gone != Gone::Yes);
        let sides = merge.began.index.get(&f.path);
        want.insert(f.path.clone(), entry.map(|e| Entry { mode: mode(sides, &e.mode), oid: e.oid.clone() }));
    }
    for c in &look.changes {
        let entry = match merge.change(&c.path).filter(|seen| seen.same(c) || c.choice == Some(Choice::Leave)) {
            Some(Change { choice: Some(Choice::Take), .. }) => c.now.clone(),
            Some(Change { choice: Some(Choice::Leave), .. }) if c.can_leave() => c.was.clone(),
            _ => return Err(Refused::Unseen(format!("{} ({}) changed since you looked.", c.path, c.verb()))),
        };
        want.insert(c.path.clone(), entry);
    }
    Ok(want)
}

/// Whether a conflicted file can be run, as git merges that: the side that changed it wins.
/// `on_disk` stands when the sides don't say.
fn mode(sides: Option<&Slot>, on_disk: &str) -> String {
    let Some(Slot::Conflicted([base, Some(ours), Some(theirs)])) = sides else { return on_disk.to_owned() };
    let ours_kept_it = base.as_ref().is_some_and(|b| b.mode == ours.mode);
    if ours_kept_it { theirs.mode.clone() } else { ours.mode.clone() }
}

/// Pushes exactly `commit` to `target`'s branch on `remote`, never forced: when the remote has
/// commits this one doesn't, it's refused, and the commit stays here.
pub fn push(env: &Env, target: &Target, remote: &str, commit: &str) -> Result<(), String> {
    let dir = &target.worktree;
    let branch = &target.branch;
    // Said in full: neither where the branch tracks nor `remote.*.push` has a say. No tags go
    // with it, and no submodule's commits: git only says when those aren't pushed yet.
    let to = format!("{commit}:refs/heads/{branch}");
    let args = ["push", "--quiet", "--no-follow-tags", "--recurse-submodules=check", "--", remote, &to];
    index::say(env, dir, &args).map_err(|e| {
        if e.contains("(fetch first)") || e.contains("(non-fast-forward)") {
            format!("{remote} has commits on {branch} that aren't here. Pull them first, then push.")
        } else {
            // Its last line only says that it failed, and where: the remote's address, in full.
            let words = e.lines().filter(|l| !l.starts_with("error: failed to push some refs"));
            words.collect::<Vec<_>>().join("\n")
        }
    })?;
    // A branch pushed for the first time tracks where it went, as the toolbar's Push leaves it.
    let local = &target.local;
    let of = format!("refs/heads/{local}");
    if index::say(env, dir, &["for-each-ref", "--format=%(upstream)", &of]).is_ok_and(|up| up.is_empty()) {
        index::say(env, dir, &["branch", "--quiet", "--set-upstream-to", &format!("{remote}/{branch}"), local]).ok();
    }
    Ok(())
}

/// The message on a stash [`abort`] makes.
pub const SET_ASIDE: &str = "Set aside in git-ex-machina as a merge was aborted";

/// Stops the merge: the worktree goes back to the commit it was on. What changed since the
/// merge began, and would go with it, is set aside in a stash first; returns those files.
pub fn abort(env: &Env, target: &Target, merge: &Merge) -> Result<Vec<String>, Refused> {
    let dir = &target.worktree;
    let began = &merge.began;
    let now = Here::read(env, dir).map_err(Refused::Git)?;
    if began.undone(&now) {
        Began::forget(&now.git_dir);
        return Ok(Vec::new());
    }
    let now = began.check(env, target)?;
    let look = changes::look(env, dir, &now.git_dir, merge).map_err(Refused::Git)?;
    // What git puts back is what's staged and not the last commit's: only that is at risk.
    let args = ["diff-index", "--cached", "--name-only", "-z", "--no-renames", "HEAD"];
    let touched = index::names(&index::feed(env, dir, None, &args, b"").map_err(Refused::Git)?);
    let mut aside: Vec<&str> = Vec::new();
    for path in &touched {
        let changed =
            look.changes.iter().any(|c| c.path == *path)
                || look.elsewhere.iter().any(|e| e.path == *path && e.left.as_ref() != index::entry(&look.disk, path))
                || merge.files.iter().filter(|f| f.path == *path).any(|f| {
                    f.unseen() || !matches!(disk::read(env, dir, path), Ok(Some(text)) if text == f.on_disk())
                });
        let exists = |i: &Index| index::entry(i, path).is_some();
        if changed && (exists(&look.disk) || exists(&look.index)) {
            aside.push(path);
        }
    }
    if let Some(path) = aside.iter().find(|p| !index::nameable(p)) {
        return Err(Refused::Git(format!(
            "{path} changed since the merge began, and its name isn't UTF-8. Put it aside in a terminal first."
        )));
    }
    if !aside.is_empty() {
        set_aside(env, dir, &now, &look, &aside).map_err(Refused::Git)?;
    }
    // Git won't put back a file that isn't as it's staged, so each is staged as it is: exactly
    // what was just set aside, or it changed again and nothing is aborted.
    let merged: Vec<&str> = touched
        .iter()
        .map(String::as_str)
        .filter(|p| look.index.get(*p).is_some_and(|s| s.merged().is_some()))
        .collect();
    let stage = merged.iter().filter(|p| index::entry(&look.index, p) != index::entry(&look.disk, p));
    index::put(env, dir, None, stage.map(|p| (*p, index::entry(&look.disk, p)))).map_err(Refused::Git)?;
    index::say(env, dir, &["update-index", "-q", "--refresh"]).ok();
    index::say(env, dir, &["merge", "--abort"]).map_err(Refused::Git)?;
    Began::forget(&now.git_dir);
    Ok(aside.into_iter().map(str::to_owned).collect())
}

/// Stashes `paths` as they're staged and as they are on disk, on top of the last commit.
fn set_aside(env: &Env, dir: &Path, now: &Here, look: &Look, paths: &[&str]) -> Result<(), String> {
    let tree = |of: &Index| {
        let scratch = Scratch::empty(&now.git_dir);
        index::feed(env, dir, Some(scratch.path()), &["read-tree", "HEAD"], b"")?;
        index::put(env, dir, Some(scratch.path()), paths.iter().map(|p| (*p, index::entry(of, p))))?;
        index::feed(env, dir, Some(scratch.path()), &["write-tree"], b"")
            .map(|out| String::from_utf8_lossy(&out).trim().to_owned())
    };
    // A stash is a commit of the worktree whose second parent is a commit of the index.
    let staged = index::say(env, dir, &["commit-tree", "-p", "HEAD", "-m", SET_ASIDE, &tree(&look.index)?])?;
    let stash =
        index::say(env, dir, &["commit-tree", "-p", "HEAD", "-p", &staged, "-m", SET_ASIDE, &tree(&look.disk)?])?;
    index::say(env, dir, &["stash", "store", "--quiet", "--message", SET_ASIDE, &stash]).map(|_| ())
}

/// Says why the base changed each conflict's lines: the commit, and its pull request.
fn explain(env: &Env, target: &Target, merge: &mut Merge, forge: Option<&dyn Forge>) {
    let dir = &target.worktree;
    let Ok(fork) = git::run(env, dir, &["merge-base", "HEAD", &merge.began.base_commit]) else { return };
    let fork = fork.trim().to_owned();
    let merged: Vec<PullSummary> = forge
        .and_then(|f| f.pulls().ok())
        .map(|all| all.into_iter().filter(|p| p.merge_commit.is_some()).collect())
        .unwrap_or_default();
    let by_commit = local::commit_pulls(env, dir, &merged);
    let mut known: HashMap<u64, Option<WhyPull>> = HashMap::new();
    let mut describe = |n: u64| {
        known
            .entry(n)
            .or_insert_with(|| {
                let summary = merged.iter().find(|p| p.number == n)?;
                let body = forge.and_then(|f| f.pull(n).ok()).map(|p| p.body).unwrap_or_default();
                let reason = body.lines().map(str::trim).find(|l| !l.is_empty()).map(str::to_owned);
                let merged_at = summary.merge_commit.as_deref().and_then(|c| {
                    let t = git::run(env, dir, &["log", "-1", "--format=%ct", c]).ok()?;
                    jiff::Timestamp::from_second(t.trim().parse().ok()?).ok()
                });
                Some(WhyPull {
                    number: n,
                    title: summary.title.clone(),
                    author: summary.author.name.clone(),
                    reason,
                    merged: merged_at,
                })
            })
            .clone()
    };
    let base = merge.began.base_commit.clone();
    for file in &mut merge.files {
        for c in &mut file.conflicts {
            c.why = why::find(env, dir, (&fork, &base), &file.path, &c.hunk, &by_commit, &mut describe);
        }
    }
}
