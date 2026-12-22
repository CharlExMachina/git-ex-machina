//! Starting the merge: only where it can be undone and would overwrite nothing, with the base
//! freshly fetched, and with a record of exactly what git made of it. A merge this record
//! describes is picked up again; any other one under way is refused.

use std::collections::HashSet;
use std::path::Path;

use super::Target;
use super::began::{Began, Elsewhere, Here};
use super::index::{self, Scratch, Slot};
use super::{disk, index::feed};
use crate::env::Env;
use crate::git;

/// The merge of `target`'s base into its branch: started, or the one started here earlier.
pub fn start(env: &Env, target: &Target) -> Result<Began, String> {
    let dir = &target.worktree;
    let name = &target.worktree_name;
    let now = Here::read(env, dir)?;
    if now.branch.as_deref() != Some(target.branch.as_str()) {
        let (has, wants) = (now.branch_name(), &target.branch);
        return Err(format!("{name} has {has} checked out, not {wants}. Check out {wants} there first."));
    }
    if !now.merging.is_empty() {
        let base = target.base_ref();
        return Began::load(&now.git_dir).filter(|b| b.is(&now) && b.base == base).ok_or_else(|| {
            format!(
                "{name} is in the middle of a merge git-ex-machina didn't start. Finish it there, or give it up with git merge --abort, then merge {base} from here."
            )
        });
    }
    clean(env, target, &now)?;
    let base_commit = fetch(env, target)?;
    in_the_way(env, target, &now, &base_commit)?;
    merge(env, target, &base_commit)?;
    // From here on the merge is ours: if it can't be recorded, it's undone.
    record(env, target, &base_commit).inspect_err(|_| {
        git::run(env, dir, &["merge", "--abort"]).ok();
    })
}

/// Refuses a worktree with uncommitted changes, those git was told to overlook included: a
/// merge would mix with the first and overwrite the second.
fn clean(env: &Env, target: &Target, now: &Here) -> Result<(), String> {
    let dir = &target.worktree;
    let name = &target.worktree_name;
    let dirty = index::say(env, dir, &["status", "--porcelain", "--untracked-files=no"])?;
    if !dirty.is_empty() {
        return Err(format!(
            "{name} has uncommitted changes. Commit or stash them first, so aborting the merge can put everything back."
        ));
    }
    let scratch = Scratch::copy(&now.git_dir)?;
    // It fails when it finds any, and names each: `clean.txt: needs update`.
    let mut look = git::command(env, dir, &["update-index", "--ignore-submodules", "--really-refresh"]);
    let out = look.env("GIT_INDEX_FILE", scratch.path()).output().map_err(|e| e.to_string())?;
    let said = String::from_utf8_lossy(&out.stdout).into_owned();
    match said.lines().find_map(|l| l.strip_suffix(": needs update")) {
        Some(path) => Err(format!(
            "{path} in {name} has changes git was told to overlook (--assume-unchanged), and merging could overwrite them. Commit it or put it aside first."
        )),
        None => Ok(()),
    }
}

/// The base as the remote has it now: its commit.
fn fetch(env: &Env, target: &Target) -> Result<String, String> {
    let dir = &target.worktree;
    // Named in full, so it lands where it's read from whatever the remote is set to fetch.
    let into = format!("+refs/heads/{0}:{1}", target.base, tracking(&target.remote, &target.base));
    index::say(env, dir, &["fetch", "--quiet", &target.remote, &into])
        .map_err(|e| format!("Couldn't fetch {}: {e}", target.base))?;
    index::say(env, dir, &["rev-parse", "--verify", &format!("{}^{{commit}}", tracking(&target.remote, &target.base))])
}

fn tracking(remote: &str, branch: &str) -> String {
    format!("refs/remotes/{remote}/{branch}")
}

/// Refuses when the merge would write a file where the worktree has one git doesn't track: git
/// goes right over those it ignores. The merge is tried in memory first, so this is every file
/// it writes, however it comes to: added, brought back, or moved along with its folder.
fn in_the_way(env: &Env, target: &Target, now: &Here, base_commit: &str) -> Result<(), String> {
    let dir = &target.worktree;
    let args = ["merge-tree", "--write-tree", "-z", "--name-only", "--no-messages", &now.head, base_commit];
    let out = git::command(env, dir, &args).output().map_err(|e| e.to_string())?;
    // 1 says it conflicts: the tree is there all the same.
    let tree = match out.status.code() {
        Some(0 | 1) => index::names(&out.stdout).into_iter().next().unwrap_or_default(),
        _ => {
            let why = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            return Err(format!("git couldn't merge {}: {why}", target.base_ref()));
        }
    };
    let written = index::names(&feed(env, dir, None, &["ls-tree", "-r", "-z", "--name-only", &tree], b"")?);
    // Compared without case: on many disks that's the same file.
    let tracked: HashSet<String> = index::read(env, dir, None)?.into_keys().map(|p| p.to_lowercase()).collect();
    let folders: HashSet<&str> = tracked.iter().flat_map(|p| folders_of(p)).collect();
    let on_disk = |p: &str| std::fs::symlink_metadata(dir.join(p)).ok();
    for path in &written {
        let name = path.to_lowercase();
        let lost = if folders.contains(name.as_str()) {
            // A folder becomes a file: what git ignores in it would go too.
            let ignored = ["ls-files", "--others", "--ignored", "--exclude-standard", "-z", "--", path];
            index::names(&feed(env, dir, None, &ignored, b"")?).into_iter().next()
        } else if tracked.contains(&name) || folders_of(&name).any(|f| tracked.contains(f)) {
            None
        } else {
            let blocked = folders_of(path).any(|f| on_disk(f).is_some_and(|m| !m.is_dir()));
            (blocked || on_disk(path).is_some()).then(|| path.clone())
        };
        if let Some(lost) = lost {
            return Err(format!(
                "Merging {} would overwrite {lost} in {}, which git doesn't track. Move it aside first.",
                target.base, target.worktree_name
            ));
        }
    }
    Ok(())
}

/// The folders `path` is in: `a`, then `a/b`, for `a/b/c`.
fn folders_of(path: &str) -> impl Iterator<Item = &str> {
    path.match_indices('/').map(|(i, _)| &path[..i])
}

/// Runs the merge, stopping before its commit.
fn merge(env: &Env, target: &Target, base_commit: &str) -> Result<(), String> {
    let dir = &target.worktree;
    let short = target.base_ref();
    // The short name is what git's message says, while it means the same commit (a tag could
    // have it too).
    let same = index::say(env, dir, &["rev-parse", "--verify", &format!("{short}^{{commit}}")]);
    let base = if same.as_deref() == Ok(base_commit) { short } else { tracking(&target.remote, &target.base) };
    // A resolution git remembers from another time would be taken without a word.
    let never = ["-c", "rerere.enabled=false", "-c", "rerere.autoUpdate=false"];
    let args = [&never[..], &["merge", "--no-ff", "--no-squash", "--no-commit", "--no-edit", &base]].concat();
    let out = git::command(env, dir, &args).output().map_err(|e| e.to_string())?;
    let merging = Here::read(env, dir)?.merging;
    if merging == [base_commit] {
        return Ok(());
    }
    let words = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    Err(match (merging.is_empty(), out.status.success()) {
        (true, true) => {
            format!("{} already has everything in {}: there's nothing to merge.", target.branch, target.base)
        }
        (true, false) => format!("git couldn't merge {base}: {}", words.trim()),
        (false, _) => format!("Something else started a merge in {} at the same time.", target.worktree_name),
    })
}

/// What git made of the merge, before anyone touches it.
fn record(env: &Env, target: &Target, base_commit: &str) -> Result<Began, String> {
    let dir = &target.worktree;
    let now = Here::read(env, dir)?;
    let index = index::read(env, dir, None)?;
    let untracked = index::untracked(env, dir)?;
    let on_disk = index::disk(env, dir, &now.git_dir, &index, &untracked)?;
    let apart = index.iter().filter_map(|(path, slot)| {
        let left = index::entry(&on_disk, path);
        slot.merged().filter(|e| left != Some(*e)).map(|_| (path.clone(), left.cloned()))
    });
    let (mut marked, mut elsewhere) = (Vec::new(), Vec::new());
    for (path, slot) in &index {
        let Slot::Conflicted(sides) = slot else { continue };
        match disk::shown(env, dir, path, sides, &target.base) {
            Ok(m) => marked.push(m),
            Err(why) => {
                elsewhere.push(Elsewhere { path: path.clone(), why, left: index::entry(&on_disk, path).cloned() });
            }
        }
    }
    let remote = push_remote(env, target)?;
    let began = Began {
        branch: target.branch.clone(),
        base: target.base_ref(),
        head: now.head.clone(),
        base_commit: base_commit.to_owned(),
        unpushed: unpushed(env, dir, &remote, &target.branch)?,
        remote,
        apart: apart.collect(),
        index,
        untracked,
        marked,
        elsewhere,
    };
    began.keep(&now.git_dir)?;
    Ok(began)
}

/// The remote the branch is pushed to, as git's settings have it: a fork's, for some.
fn push_remote(env: &Env, target: &Target) -> Result<String, String> {
    let of = format!("refs/heads/{}", target.branch);
    let set = index::say(env, &target.worktree, &["for-each-ref", "--format=%(push:remotename)", &of])?;
    // `.` is this repository: the branch follows another one here.
    Ok(if set.is_empty() || set == "." { target.remote.clone() } else { set })
}

/// The branch's own commits that go with the merge's push: `1a2b3c4 Say when nothing matches`.
fn unpushed(env: &Env, dir: &Path, remote: &str, branch: &str) -> Result<Vec<String>, String> {
    let there = tracking(remote, branch);
    let known = index::say(env, dir, &["rev-parse", "--verify", "--quiet", &there]).is_ok();
    let since: &[&str] = if known { &["--not", &there] } else { &["--not", "--remotes"] };
    let out = index::say(env, dir, &[&["log", "--format=%h %s", "HEAD"], since].concat())?;
    Ok(out.lines().map(str::to_owned).collect())
}
