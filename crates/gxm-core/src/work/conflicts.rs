//! What a pull request conflicts in, and which merge into its base caused it, worked out with
//! git: the merge is tried in memory (`git merge-tree`), and the culprit is the newest change
//! to a conflicting file that a pull request merged into the base since the branch forked. Git
//! here finds the changes ([`suspects`]); the provider says which pull request merged each.

use std::path::Path;

use super::read::Base;
use crate::env::Env;
use crate::git;

/// How many of the newest changes to the conflicting files the provider is asked about: past
/// these, changes pushed without a pull request leave the culprit unnamed.
const SUSPECTS: usize = 5;

/// A pull request's conflicts with its base.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflict {
    /// The base branch's name: `main`.
    pub base: String,
    /// The files that conflict, as far as git here can tell (empty when it can't).
    pub files: Vec<String>,
    /// The pull request whose merge into the base brought the conflicting change, when one did.
    pub since: Option<u64>,
}

impl Conflict {
    /// `Conflicts with main in src/sidebar.rs, since #121 landed`.
    pub fn sentence(&self) -> String {
        let mut s = format!("Conflicts with {}", self.base);
        match self.files.as_slice() {
            [] => {}
            [one] => s.push_str(&format!(" in {one}")),
            [a, b] => s.push_str(&format!(" in {a} and {b}")),
            [a, rest @ ..] => s.push_str(&format!(" in {a} and {} more files", rest.len())),
        }
        if let Some(n) = self.since {
            s.push_str(&format!(", since #{n} landed"));
        }
        s
    }
}

/// What merging `head` into `base` conflicts in, for a pull request the provider says conflicts,
/// with no culprit yet. When git here can't tell, because a side isn't fetched or its copy of the
/// base is behind and merges cleanly, the provider's word stands, without detail.
pub fn find(env: &Env, repo: &Path, base: &Base, head: &str) -> Conflict {
    let files = base.here.as_deref().and_then(|here| conflicting_files(env, repo, here, head)).unwrap_or_default();
    Conflict { base: base.name.clone(), files, since: None }
}

/// The newest commits on `base`'s first-parent line since `head` forked from it that changed one
/// of `files`, newest first: each is a merge (or a squash) into the base, or a push to it. The
/// newest a pull request merged is the culprit.
pub fn suspects(env: &Env, repo: &Path, base: &Base, head: &str, files: &[String]) -> Vec<String> {
    let Some(here) = base.here.as_deref().filter(|_| !files.is_empty()) else { return Vec::new() };
    // Each commit's change against its first parent, merges included, which `-- <path>` would
    // leave out: they take the file from their other parent.
    let args = ["log", "--first-parent", "--diff-merges=first-parent", "--name-only", "--format=%x00%H", here];
    let Ok(out) = git::run(env, repo, &[&args[..], &[&format!("^{head}")]].concat()) else { return Vec::new() };
    let mut found: Vec<String> = Vec::new();
    let mut commit = None;
    for line in out.lines() {
        if let Some(c) = line.strip_prefix('\0') {
            commit = Some(c);
        } else if let Some(c) = commit
            && files.iter().any(|f| f == line)
            && found.last().map(String::as_str) != Some(c)
        {
            found.push(c.to_owned());
            if found.len() == SUSPECTS {
                break;
            }
        }
    }
    found
}

/// The files merging `head` into `base` conflicts in: empty when it merges cleanly, None when
/// git can't try (a commit is missing).
fn conflicting_files(env: &Env, repo: &Path, base: &str, head: &str) -> Option<Vec<String>> {
    // merge-tree says 1 for a commit it doesn't have, as for a conflict: ask first.
    for rev in [base, head] {
        git::run(env, repo, &["cat-file", "-e", &format!("{rev}^{{commit}}")]).ok()?;
    }
    let out = git::command(env, repo, &["merge-tree", "--write-tree", "--name-only", "--no-messages", base, head])
        .output()
        .ok()?;
    match out.status.code() {
        Some(0) => Some(Vec::new()),
        // The tree it wrote, then each conflicting file once per stage.
        Some(1) => {
            let mut files: Vec<String> = String::from_utf8_lossy(&out.stdout)
                .lines()
                .skip(1)
                .filter(|l| !l.is_empty())
                .map(str::to_owned)
                .collect();
            files.dedup();
            Some(files)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_conflict_names_its_files_and_the_merge_that_caused_it() {
        let c = |files: &[&str], since| Conflict {
            base: "main".to_owned(),
            files: files.iter().map(|f| (*f).to_owned()).collect(),
            since,
        };
        assert_eq!(c(&[], None).sentence(), "Conflicts with main");
        assert_eq!(
            c(&["src/sidebar.rs"], Some(121)).sentence(),
            "Conflicts with main in src/sidebar.rs, since #121 landed"
        );
        assert_eq!(c(&["a.rs", "b.rs"], None).sentence(), "Conflicts with main in a.rs and b.rs");
        assert_eq!(c(&["a.rs", "b.rs", "c.rs"], None).sentence(), "Conflicts with main in a.rs and 2 more files");
    }
}
