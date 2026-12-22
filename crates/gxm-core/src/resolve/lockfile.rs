//! Lockfiles: generated, so no one resolves them line by line. A conflicted one is shown like
//! any other file, and the person can have its tool write it again from the base's version and
//! the merged manifests. That runs a package manager, so it only ever happens when they ask,
//! with the command said first, and only in a form that writes the lockfile and nothing else:
//! no packages installed, no scripts run.

use std::cell::LazyCell;
use std::path::Path;

use super::began::Refused;
use super::index::{self, Slot};
use super::{Merge, Target, disk};
use crate::env::Env;
use crate::harness;

/// A lockfile kind, by its file name and, for Yarn, by who wrote it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lockfile {
    Cargo,
    Npm,
    Pnpm,
    /// Yarn 1.
    YarnClassic,
    /// Yarn 2 and later.
    Yarn,
}

/// A conflicted lockfile, and how it can be written again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rewrite {
    pub path: String,
    pub kind: Lockfile,
    /// The command that would run, or why none can.
    pub how: Result<String, String>,
}

impl Lockfile {
    /// The kind of lockfile `path` is, if it's one, holding `text`.
    pub fn of(path: &str, text: &str) -> Option<Lockfile> {
        match Path::new(path).file_name()?.to_str()? {
            "Cargo.lock" => Some(Lockfile::Cargo),
            "package-lock.json" => Some(Lockfile::Npm),
            "pnpm-lock.yaml" => Some(Lockfile::Pnpm),
            "yarn.lock" if text.lines().any(|l| l.trim_end() == "__metadata:") => Some(Lockfile::Yarn),
            "yarn.lock" => Some(Lockfile::YarnClassic),
            _ => None,
        }
    }

    /// The tool that writes it.
    pub fn tool(self) -> &'static str {
        match self {
            Lockfile::Cargo => "cargo",
            Lockfile::Npm => "npm",
            Lockfile::Pnpm => "pnpm",
            Lockfile::Yarn | Lockfile::YarnClassic => "yarn",
        }
    }

    /// What makes it match the manifests and does nothing else, upgrading nothing already in
    /// it. None for Yarn 1, which can't without installing every package.
    pub fn rewrite(self) -> Option<&'static [&'static str]> {
        match self {
            Lockfile::Cargo => Some(&["update", "--workspace"]),
            Lockfile::Npm => Some(&["install", "--package-lock-only", "--ignore-scripts", "--no-audit", "--no-fund"]),
            Lockfile::Pnpm => Some(&["install", "--lockfile-only", "--ignore-scripts"]),
            Lockfile::Yarn => Some(&["install", "--mode=update-lockfile"]),
            Lockfile::YarnClassic => None,
        }
    }
}

/// The conflicted lockfiles, each with the command that would write it again.
pub fn offers(env: &Env, merge: &Merge) -> Vec<Rewrite> {
    // Finding the person's tools can start their shell: only for a lockfile.
    let tools = LazyCell::new(|| harness::with_login_path(env));
    let offer = |path: &str, kind: Lockfile| {
        let tool = kind.tool();
        let how = match kind.rewrite() {
            None => {
                Err("Yarn 1 can't write it without installing every package: resolve it here, or run yarn yourself"
                    .to_owned())
            }
            Some(_) if tools.which(tool).is_none() => Err(format!("{tool} isn't installed to write it again")),
            Some(args) => Ok(format!("{tool} {}", args.join(" "))),
        };
        Rewrite { path: path.to_owned(), kind, how }
    };
    merge.files.iter().filter_map(|f| Lockfile::of(&f.path, &f.on_disk()).map(|kind| offer(&f.path, kind))).collect()
}

/// Has its tool write the lockfile at `path` again: the base's version, then the tool, in its
/// folder. When the tool fails, the file goes back to what it was.
pub fn rewrite(env: &Env, target: &Target, merge: &Merge, path: &str) -> Result<(), Refused> {
    let dir = &target.worktree;
    let tools = harness::with_login_path(env);
    merge.began.check(env, target)?;
    let said = |why: String| Refused::Git(format!("{path} wasn't written again: {why}"));
    let offer = merge.lockfiles.iter().find(|l| l.path == path);
    let file = merge.files.iter().find(|f| f.path == path);
    let (Some(kind), Some(file)) = (offer.map(|l| l.kind), file) else {
        return Err(said("it isn't a lockfile here".to_owned()));
    };
    let (Some(args), Some(tool)) = (kind.rewrite(), tools.which(kind.tool())) else {
        return Err(said(format!("{} can't", kind.tool())));
    };
    let Some(Slot::Conflicted([_, _, Some(theirs)])) = merge.began.index.get(path) else {
        return Err(said("the base doesn't have it".to_owned()));
    };
    let was = file.on_disk();
    if disk::read(env, dir, path).map_err(said)?.as_deref() != Some(&was) {
        return Err(Refused::Unseen(format!("{path} changed on disk since you looked at it.")));
    }
    let checked_out = ["cat-file", "--filters", &format!("--path={path}"), &theirs.oid];
    let base = index::feed(env, dir, None, &checked_out, b"")
        .and_then(|raw| String::from_utf8(raw).map_err(|_| "it isn't UTF-8 text".to_owned()))
        .map_err(said)?;
    let folder = dir.join(path).parent().map_or_else(|| dir.clone(), Path::to_path_buf);
    let run = |args: &[&str]| {
        let mut cmd = harness::command(&tools, &tool);
        cmd.args(args).current_dir(&folder);
        // Newer Yarns obey it whatever a project's own settings say.
        cmd.env("YARN_ENABLE_SCRIPTS", "false");
        let out = cmd.output().map_err(|e| e.to_string())?;
        if out.status.success() {
            return Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned());
        }
        let words = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        Err(if words.is_empty() { String::from_utf8_lossy(&out.stdout).trim().to_owned() } else { words })
    };
    // Yarn 1 takes a flag it doesn't know without a word, then installs everything.
    if kind == Lockfile::Yarn {
        let version = run(&["--version"]).map_err(said)?;
        if version.starts_with("0.") || version.starts_with("1.") {
            return Err(said(format!("the yarn here is {version}, which would install every package")));
        }
    }
    disk::write(env, dir, path, &base).map_err(said)?;
    run(args).map(|_| ()).map_err(|why| {
        let back = disk::write(env, dir, path, &was).err().map(|e| format!(" Putting it back failed too: {e}"));
        said(why + &back.unwrap_or_default())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lockfiles_by_name_and_how_each_is_written_again() {
        assert_eq!(Lockfile::of("Cargo.lock", ""), Some(Lockfile::Cargo));
        assert_eq!(Lockfile::of("web/package-lock.json", ""), Some(Lockfile::Npm));
        assert_eq!(Lockfile::of("yarn.lock", "# yarn lockfile v1\n"), Some(Lockfile::YarnClassic));
        assert_eq!(Lockfile::of("yarn.lock", "# generated\n\n__metadata:\n  version: 8\n"), Some(Lockfile::Yarn));
        assert_eq!(Lockfile::of("apps/site/pnpm-lock.yaml", ""), Some(Lockfile::Pnpm));
        assert_eq!(Lockfile::of("Cargo.toml", ""), None);
        assert_eq!(Lockfile::of("docs/Cargo.lock.md", ""), None);
        assert_eq!(Lockfile::YarnClassic.rewrite(), None, "it'd install every package");
    }
}
