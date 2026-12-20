//! Match checkouts to the repository and ref they track. GitHub CLI can record the fork URL
//! directly as a branch's remote, even when git status shows no upstream.

use std::collections::HashMap;
use std::path::Path;

use super::{Local, Worktree};
use crate::env::Env;
use crate::forge::model::{HeadRepository, Pull, PullSummary};
use crate::git::{self, GitError};
use crate::remote::{Provider, Remote};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tracking {
    Origin(String),
    Fork { repository: String, branch: String },
    Pull(u64),
    Unknown,
}

impl Local {
    /// Git often sets a new branch's upstream to the branch it started from.
    /// Only use a different upstream name when it can identify a renamed checkout.
    pub(super) fn on_origin<'w>(&self, w: &'w Worktree, pulls: &[Pull]) -> Option<&'w str> {
        let branch = w.branch.as_deref()?;
        match &w.upstream {
            None => Some(branch),
            Some(Tracking::Origin(upstream)) => {
                if branch == upstream
                    || upstream == &self.base
                    || self.worktrees.iter().any(|other| other.branch.as_ref() == Some(upstream))
                    || pulls.iter().any(|p| p.summary.local_branch() == Some(branch))
                {
                    return Some(branch);
                }
                let source = pulls.iter().find(|p| p.summary.local_branch() == Some(upstream));
                let at_source = source.is_some_and(|p| w.head.as_ref() == Some(&p.summary.head_sha));
                let from_base = pulls.iter().any(|p| p.summary.base_ref == *upstream);
                if (from_base && !at_source) || (source.is_none() && w.unpushed > 0) {
                    Some(branch)
                } else {
                    Some(upstream)
                }
            }
            _ => None,
        }
    }

    pub(super) fn tracks(&self, w: &Worktree, pull: &PullSummary, pulls: &[Pull]) -> bool {
        match (&w.upstream, &pull.head_repo) {
            (Some(Tracking::Pull(number)), _) => pull.number == *number,
            (Some(Tracking::Fork { repository, branch }), HeadRepository::Fork(name)) => {
                name.eq_ignore_ascii_case(repository) && *branch == pull.head_ref
            }
            (_, HeadRepository::Here) => self.on_origin(w, pulls) == Some(pull.head_ref.as_str()),
            _ => false,
        }
    }

    /// A single PR can have several local aliases. Never pick one by directory order.
    pub(super) fn tracking(&self, pull: &PullSummary, pulls: &[Pull]) -> Option<&Worktree> {
        let mut matches = self.worktrees.iter().filter(|w| self.tracks(w, pull, pulls));
        let first = matches.next()?;
        matches.next().is_none().then_some(first)
    }
}

pub(super) fn read(env: &Env, repo: &Path) -> Result<HashMap<String, Tracking>, GitError> {
    let pattern = r"^(branch\..*\.(remote|merge)|remote\..*\.url)$";
    let config = match git::run(env, repo, &["config", "--null", "--get-regexp", pattern]) {
        Ok(config) => config,
        Err(GitError::Failed { code: Some(1), .. }) => return Ok(HashMap::new()),
        Err(err) => return Err(err),
    };
    let mut values: HashMap<&str, Vec<&str>> = HashMap::new();
    for (key, value) in config.split('\0').filter_map(|pair| pair.split_once('\n')) {
        values.entry(key).or_default().push(value);
    }
    let one = |key: &str| match values.get(key)?.as_slice() {
        [value] => Some(*value),
        _ => None,
    };
    let remote = |name: &str| {
        let raw = Remote::parse(one(&format!("remote.{name}.url")).unwrap_or(name));
        if raw.as_ref().is_some_and(|r| r.provider != Provider::Other) {
            return raw;
        }
        // --get-url expands insteadOf aliases without contacting the remote.
        git::run(env, repo, &["ls-remote", "--get-url", "--", name]).ok().and_then(|url| Remote::parse(&url)).or(raw)
    };
    let origin = remote("origin");
    let tracking = |branch: &str, merges: &[&str]| {
        let [reference] = merges else { return None };
        let name = one(&format!("branch.{branch}.remote"))?;
        if name == "." {
            return Some(Tracking::Origin(branch.to_owned()));
        }
        if name == "origin" {
            if let Some(id) = reference.strip_prefix("refs/pull/").and_then(|r| r.strip_suffix("/head")) {
                return Some(Tracking::Pull(id.parse().ok()?));
            }
            return Some(Tracking::Origin(reference.strip_prefix("refs/heads/")?.to_owned()));
        }
        let branch = reference.strip_prefix("refs/heads/")?.to_owned();
        let (source, origin) = (remote(name)?, origin.as_ref()?);
        if origin.host.is_empty() || !source.host.eq_ignore_ascii_case(&origin.host) {
            return None;
        }
        if source.owner.eq_ignore_ascii_case(&origin.owner) && source.name.eq_ignore_ascii_case(&origin.name) {
            return Some(Tracking::Origin(branch));
        }
        Some(Tracking::Fork { repository: format!("{}/{}", source.owner, source.name), branch })
    };
    let mut out = HashMap::new();
    for (key, merges) in &values {
        if let Some(branch) = key.strip_prefix("branch.").and_then(|b| b.strip_suffix(".merge")) {
            out.insert(branch.to_owned(), tracking(branch, merges).unwrap_or(Tracking::Unknown));
        }
    }
    Ok(out)
}
