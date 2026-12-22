//! `git worktree list`, whichever git this is, and what each checkout is in the middle of.

use std::path::{Path, PathBuf};

use crate::env::Env;
use crate::git::{self, GitError};

/// What git exits with when it doesn't know one of the options it's given.
const USAGE: i32 = 129;

/// A checkout git knows of. It may not be there: git lists it from its own notes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Listed {
    pub path: PathBuf,
    /// The repository's own checkout. A bare repository has none.
    pub main: bool,
    pub head: Option<String>,
    pub branch: Option<String>,
    /// Why it's locked, empty when no one said. A locked one may be on a drive that isn't here.
    pub locked: Option<String>,
    /// Its folder is gone and it isn't locked, so git will forget it.
    pub prunable: bool,
}

/// Every checkout git lists, the main one first.
pub(super) fn read(env: &Env, repo: &Path) -> Result<Vec<Listed>, GitError> {
    match git::run(env, repo, &["worktree", "list", "--porcelain", "-z"]) {
        Ok(out) => Ok(parse(out.split('\0').map(str::to_owned))),
        // Before 2.36, which Ubuntu 22.04 still has, git doesn't take `-z` here.
        Err(GitError::Failed { code: Some(USAGE), .. }) => {
            let out = git::run(env, repo, &["worktree", "list", "--porcelain"])?;
            Ok(parse(attributes(&out).into_iter()))
        }
        Err(error) => Err(error),
    }
}

/// The attributes `git worktree list --porcelain` prints a line each, as `-z` has them. A path is
/// written as it is, line breaks and all, so it runs until the attribute that always follows it.
/// Only the reason for a lock is quoted.
fn attributes(out: &str) -> Vec<String> {
    let mut all: Vec<String> = Vec::new();
    let mut in_path = false;
    for line in out.lines() {
        in_path &= line != "bare" && !line.starts_with("HEAD ");
        match all.last_mut() {
            Some(path) if in_path => {
                path.push('\n');
                path.push_str(line);
            }
            _ => {
                in_path = line.starts_with("worktree ");
                all.push(match line.strip_prefix("locked ") {
                    Some(reason) => format!("locked {}", unquoted(reason)),
                    None => line.to_owned(),
                });
            }
        }
    }
    all
}

/// `text` as it was before git put it in quotes, C's way: `"on a drive\nask Lea"`.
fn unquoted(text: &str) -> String {
    let Some(inner) = text.strip_prefix('"').and_then(|t| t.strip_suffix('"')) else { return text.to_owned() };
    let mut out = Vec::new();
    let mut rest = inner.bytes().peekable();
    while let Some(byte) = rest.next() {
        if byte != b'\\' {
            out.push(byte);
            continue;
        }
        match rest.next() {
            Some(b'a') => out.push(7),
            Some(b'b') => out.push(8),
            Some(b't') => out.push(b'\t'),
            Some(b'n') => out.push(b'\n'),
            Some(b'v') => out.push(11),
            Some(b'f') => out.push(12),
            Some(b'r') => out.push(b'\r'),
            // A byte of its own in three octal digits: git writes accents so.
            Some(first @ b'0'..=b'3') => {
                let mut value = first - b'0';
                while let Some(digit) = rest.next_if(|d| (b'0'..=b'7').contains(d)) {
                    value = value.wrapping_mul(8).wrapping_add(digit - b'0');
                }
                out.push(value);
            }
            Some(other) => out.push(other),
            None => {}
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The checkouts in `attributes`, an empty one after each. A bare repository comes first, as its
/// main checkout would, but it's no checkout.
fn parse(attributes: impl Iterator<Item = String>) -> Vec<Listed> {
    let mut list = Vec::new();
    let mut first = true;
    let mut now: Option<Listed> = None;
    for attribute in attributes.chain([String::new()]) {
        if attribute.is_empty() {
            list.extend(now.take());
            continue;
        }
        let (key, value) = attribute.split_once(' ').unwrap_or((&attribute, ""));
        if key == "worktree" {
            now = Some(Listed { path: PathBuf::from(value), main: first, ..Listed::default() });
            first = false;
            continue;
        }
        let Some(l) = &mut now else { continue };
        match key {
            "HEAD" => l.head = Some(value.to_owned()).filter(|sha| sha.bytes().any(|b| b != b'0')),
            "branch" => l.branch = Some(value.strip_prefix("refs/heads/").unwrap_or(value).to_owned()),
            "locked" => l.locked = Some(value.to_owned()),
            "prunable" => l.prunable = true,
            "bare" => now = None,
            _ => {}
        }
    }
    list
}

/// What a checkout can be in the middle of with its HEAD on no branch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Midway {
    Rebase,
    Bisect,
}

/// A rebase or a bisect under way in a checkout.
pub(super) struct Underway {
    /// The checkout, or None for the main one.
    checkout: Option<PathBuf>,
    pub what: Midway,
    /// The branch it goes back to at the end.
    pub branch: String,
    /// Other branches the rebase moves along with it (`git rebase --update-refs`).
    pub moves: Vec<String>,
}

impl Underway {
    pub fn is_in(&self, l: &Listed) -> bool {
        self.checkout.as_ref().map_or(l.main, |path| *path == l.path)
    }
}

/// Every rebase and bisect under way in `repo`'s checkouts, from the git dir each checkout has,
/// where git keeps note of them: that way it reads the ones whose folder isn't here too.
pub(super) fn underway(env: &Env, repo: &Path) -> Result<Vec<Underway>, GitError> {
    let common = repo.join(git::run(env, repo, &["rev-parse", "--git-common-dir"])?.trim_end_matches('\n'));
    let linked = std::fs::read_dir(common.join("worktrees")).into_iter().flatten().flatten().map(|e| e.path());
    let mut all = Vec::new();
    for dir in linked.chain([common.clone()]) {
        let checkout = if dir == common { None } else { Some(checkout_of(&dir)) };
        let Some((what, branch)) = midway(env, repo, &dir) else { continue };
        // Each branch takes three lines: its name, and where it was and will be.
        let moves = std::fs::read_to_string(dir.join("rebase-merge/update-refs")).unwrap_or_default();
        let moves = moves.lines().step_by(3).filter_map(|l| l.strip_prefix("refs/heads/")).map(str::to_owned).collect();
        all.push(Underway { checkout: checkout.flatten(), what, branch, moves });
    }
    Ok(all)
}

/// The checkout whose git dir is `dir`, by the note git keeps there of where it is. `git worktree
/// list` takes its paths from the same note.
fn checkout_of(dir: &Path) -> Option<PathBuf> {
    let note = std::fs::read_to_string(dir.join("gitdir")).ok()?;
    let path = PathBuf::from(note.trim_end()).parent()?.to_path_buf();
    // Git can write it relative to the git dir (`worktree.useRelativePaths`).
    if path.is_absolute() { Some(path) } else { dir.join(path).canonicalize().ok() }
}

fn midway(env: &Env, repo: &Path, dir: &Path) -> Option<(Midway, String)> {
    let note = |file: &str| std::fs::read_to_string(dir.join(file)).ok().map(|s| s.trim_end_matches('\n').to_owned());
    // Started from no branch, a rebase notes "detached HEAD" and a bisect a commit.
    for file in ["rebase-merge/head-name", "rebase-apply/head-name"] {
        if let Some(name) = note(file).as_deref().and_then(|n| n.strip_prefix("refs/heads/")) {
            return Some((Midway::Rebase, name.to_owned()));
        }
    }
    let start = note("BISECT_START")?;
    let name = start.strip_prefix("refs/heads/").unwrap_or(&start).to_owned();
    let exists = git::run(env, repo, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{name}")]).is_ok();
    exists.then_some((Midway::Bisect, name))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The same checkouts, as each git prints them.
    #[test]
    fn both_ways_git_lists_checkouts_read_the_same() {
        let z = "worktree /code/atlas-web\0HEAD aaaa\0branch refs/heads/main\0\0\
                 worktree /w/Mi \"guía\"\nsegunda línea\0HEAD bbbb\0branch refs/heads/graph/cubic\0locked\0\0\
                 worktree /w/look\0HEAD cccc\0detached\0locked en la \"unidad\"\n\tde Léa\0\0\
                 worktree /w/new\0HEAD 0000\0branch refs/heads/new\0\0\
                 worktree /w/gone\0HEAD dddd\0branch refs/heads/gone\0prunable gitdir file points to nowhere\0\0";
        let lines = "worktree /code/atlas-web\nHEAD aaaa\nbranch refs/heads/main\n\n\
                     worktree /w/Mi \"guía\"\nsegunda línea\nHEAD bbbb\nbranch refs/heads/graph/cubic\nlocked\n\n\
                     worktree /w/look\nHEAD cccc\ndetached\nlocked \"en la \\\"unidad\\\"\\n\\tde L\\303\\251a\"\n\n\
                     worktree /w/new\nHEAD 0000\nbranch refs/heads/new\n\n\
                     worktree /w/gone\nHEAD dddd\nbranch refs/heads/gone\nprunable gitdir file points to nowhere\n\n";
        let list = parse(z.split('\0').map(str::to_owned));
        assert_eq!(parse(attributes(lines).into_iter()), list);
        let some = |s: &str| Some(s.to_owned());
        let of = |path: &str| Listed { path: path.into(), ..Listed::default() };
        assert_eq!(
            list,
            [
                Listed { main: true, head: some("aaaa"), branch: some("main"), ..of("/code/atlas-web") },
                Listed {
                    head: some("bbbb"),
                    branch: some("graph/cubic"),
                    locked: some(""),
                    ..of("/w/Mi \"guía\"\nsegunda línea")
                },
                Listed { head: some("cccc"), locked: some("en la \"unidad\"\n\tde Léa"), ..of("/w/look") },
                // A branch with no commit yet.
                Listed { branch: some("new"), ..of("/w/new") },
                Listed { head: some("dddd"), branch: some("gone"), prunable: true, ..of("/w/gone") },
            ]
        );
    }

    #[test]
    fn a_bare_repository_is_no_checkout_and_neither_is_the_next_one_the_main_one() {
        for out in [
            "worktree /code/bare.git\0bare\0\0worktree /w/one\0HEAD aaaa\0detached\0\0".replace('\0', "\n"),
            "worktree /code/two\nlines.git\nbare\n\nworktree /w/one\nHEAD aaaa\ndetached\n\n".to_owned(),
        ] {
            let list = parse(attributes(&out).into_iter());
            let read: Vec<(&Path, bool)> = list.iter().map(|l| (l.path.as_path(), l.main)).collect();
            assert_eq!(read, [(Path::new("/w/one"), false)]);
        }
    }
}
