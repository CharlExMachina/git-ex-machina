//! What git has staged, and what a worktree would be committed as: each path's mode and content
//! id. A worktree is read by adding it to a scratch copy of its index, so nothing of the
//! person's is touched, and filters, line endings, links and modes come out exactly as
//! `git add` would have them.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::env::Env;
use crate::git::{self, GitError};

pub const LINK: &str = "120000";
pub const SUBMODULE: &str = "160000";

/// A path as git keeps it: `100644` and its blob.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub mode: String,
    pub oid: String,
}

/// What the index holds for a path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Slot {
    Merged(Entry),
    /// The common ancestor's version, ours and theirs, where each has one.
    Conflicted([Option<Entry>; 3]),
}

impl Slot {
    pub fn merged(&self) -> Option<&Entry> {
        match self {
            Slot::Merged(e) => Some(e),
            Slot::Conflicted(_) => None,
        }
    }
}

pub type Index = BTreeMap<String, Slot>;

/// The entry `index` has for `path`, when it has one that doesn't conflict.
pub fn entry<'a>(index: &'a Index, path: &str) -> Option<&'a Entry> {
    index.get(path).and_then(Slot::merged)
}

/// Runs git with `input`, on the index at `index` when given, and returns what it printed. When
/// it fails, what it said about it: the person reads this, so not the command.
pub fn feed(env: &Env, dir: &Path, index: Option<&Path>, args: &[&str], input: &[u8]) -> Result<Vec<u8>, String> {
    let mut cmd = git::command(env, dir, args);
    if let Some(i) = index {
        cmd.env("GIT_INDEX_FILE", i);
    }
    let spawned = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn();
    let mut child = spawned.map_err(|e| GitError::Spawn { message: e.to_string() }.to_string())?;
    let stdin = child.stdin.take();
    // Written beside the wait: a full pipe either way would stop both.
    let out = std::thread::scope(|s| {
        s.spawn(move || stdin.map(|mut pipe| pipe.write_all(input)));
        child.wait_with_output()
    })
    .map_err(|e| e.to_string())?;
    if out.status.success() {
        return Ok(out.stdout);
    }
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    if !stderr.trim().is_empty() {
        return Err(stderr.trim().to_owned());
    }
    Err(GitError::Failed { args: args.join(" "), code: out.status.code(), stderr }.to_string())
}

/// [`feed`] without input, for a word or a few lines.
pub fn say(env: &Env, dir: &Path, args: &[&str]) -> Result<String, String> {
    feed(env, dir, None, args, b"").map(|out| String::from_utf8_lossy(&out).trim().to_owned())
}

/// A path as text. One that isn't UTF-8 is quoted, its odd bytes escaped, as git shows it.
fn name(raw: &[u8]) -> String {
    match std::str::from_utf8(raw) {
        Ok(s) => s.to_owned(),
        Err(_) => format!("\"{}\"", raw.escape_ascii()),
    }
}

/// Whether `path` is what the file is really called, so it can be handed back to git.
pub fn nameable(path: &str) -> bool {
    !path.starts_with('"')
}

/// The NUL-separated paths in `out`.
pub fn names(out: &[u8]) -> Vec<String> {
    out.split(|b| *b == 0).filter(|p| !p.is_empty()).map(name).collect()
}

/// The index at `index`, or the worktree's own.
pub fn read(env: &Env, dir: &Path, index: Option<&Path>) -> Result<Index, String> {
    let out = feed(env, dir, index, &["ls-files", "--stage", "-z"], b"")?;
    let mut found = Index::new();
    for line in out.split(|b| *b == 0).filter(|l| !l.is_empty()) {
        let odd = || format!("couldn't read the index: {:?}", String::from_utf8_lossy(line));
        let tab = line.iter().position(|b| *b == b'\t').ok_or_else(odd)?;
        let meta = String::from_utf8_lossy(&line[..tab]).into_owned();
        let mut words = meta.split(' ');
        let (Some(mode), Some(oid), Some(stage)) = (words.next(), words.next(), words.next()) else {
            return Err(odd());
        };
        let entry = Entry { mode: mode.to_owned(), oid: oid.to_owned() };
        let path = name(&line[tab + 1..]);
        match stage.parse::<usize>() {
            Ok(0) => {
                found.insert(path, Slot::Merged(entry));
            }
            Ok(n @ 1..=3) => {
                let slot = found.entry(path).or_insert_with(|| Slot::Conflicted([None, None, None]));
                if let Slot::Conflicted(sides) = slot {
                    sides[n - 1] = Some(entry);
                }
            }
            _ => return Err(odd()),
        }
    }
    Ok(found)
}

/// The files git neither tracks nor ignores. A repository inside this one isn't its business.
pub fn untracked(env: &Env, dir: &Path) -> Result<BTreeSet<String>, String> {
    let out = feed(env, dir, None, &["ls-files", "--others", "--exclude-standard", "-z"], b"")?;
    Ok(names(&out).into_iter().filter(|p| !p.ends_with('/')).collect())
}

/// An index of ours beside the real one, gone when it's dropped.
pub struct Scratch(PathBuf);

impl Scratch {
    pub fn empty(git_dir: &Path) -> Scratch {
        static MADE: AtomicU64 = AtomicU64::new(0);
        let n = MADE.fetch_add(1, Ordering::Relaxed);
        Scratch(git_dir.join(format!("gxm-index-{}-{n}", std::process::id())))
    }

    /// A copy of the worktree's index, so unchanged files needn't be read again.
    pub fn copy(git_dir: &Path) -> Result<Scratch, String> {
        let scratch = Scratch::empty(git_dir);
        match std::fs::copy(git_dir.join("index"), &scratch.0) {
            Ok(_) => Ok(scratch),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(scratch),
            Err(e) => Err(format!("couldn't copy the index: {e}")),
        }
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        std::fs::remove_file(&self.0).ok();
    }
}

/// What the worktree, whose index is `index`, would be committed as: every tracked file as it is
/// on disk, and every untracked one but `except` (those that were there before).
pub fn disk(env: &Env, dir: &Path, git_dir: &Path, index: &Index, except: &BTreeSet<String>) -> Result<Index, String> {
    let scratch = Scratch::copy(git_dir)?;
    // Git can't add a submodule with nothing checked out, as a conflicted one often has.
    let stuck = index
        .iter()
        .filter(|(_, s)| matches!(s, Slot::Conflicted(sides) if sides.iter().flatten().any(|e| e.mode == SUBMODULE)));
    put(env, dir, Some(scratch.path()), stuck.map(|(p, _)| (p.as_str(), None)))?;
    // Line endings git would only warn about aren't a reason to stop: nothing is staged here.
    const ADD: [&str; 4] = ["--literal-pathspecs", "-c", "core.safecrlf=false", "add"];
    feed(env, dir, Some(scratch.path()), &[&ADD[..], &["--update"]].concat(), b"")?;
    let new: Vec<String> = untracked(env, dir)?.into_iter().filter(|p| !except.contains(p) && nameable(p)).collect();
    if !new.is_empty() {
        // `--sparse`: outside the folders checked out, too.
        let args = [&ADD[..], &["--sparse", "--pathspec-from-file=-", "--pathspec-file-nul"]].concat();
        feed(env, dir, Some(scratch.path()), &args, new.join("\0").as_bytes())?;
    }
    read(env, dir, Some(scratch.path()))
}

/// Sets each path in the index at `index` (or the worktree's own) to its entry, or takes it out.
pub fn put<'a>(
    env: &Env,
    dir: &Path,
    index: Option<&Path>,
    entries: impl IntoIterator<Item = (&'a str, Option<&'a Entry>)>,
) -> Result<(), String> {
    let entries: Vec<_> = entries.into_iter().collect();
    if entries.is_empty() {
        return Ok(());
    }
    let long = say(env, dir, &["rev-parse", "--show-object-format"])? == "sha256";
    let none = "0".repeat(if long { 64 } else { 40 });
    // Each is taken out first, whatever stages it has: a file can then become a folder, or back.
    let mut lines: String = entries.iter().map(|(path, _)| format!("0 {none}\t{path}\0")).collect();
    for (path, entry) in entries {
        if let Some(e) = entry {
            lines.push_str(&format!("{} {} 0\t{path}\0", e.mode, e.oid));
        }
    }
    feed(env, dir, index, &["update-index", "-z", "--index-info"], lines.as_bytes()).map(|_| ())
}

/// The bytes of a blob.
pub fn blob(env: &Env, dir: &Path, oid: &str) -> Result<Vec<u8>, String> {
    feed(env, dir, None, &["cat-file", "blob", oid], b"")
}
