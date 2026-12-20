//! Match checkouts to the repository and ref they track. GitHub CLI can record the fork URL
//! directly as a branch's remote, even when git status shows no upstream.

use std::collections::HashMap;
use std::path::Path;

use super::Worktree;
use crate::env::Env;
use crate::forge::model::{HeadRepository, PullSummary};
use crate::git::{self, GitError};
use crate::remote::Remote;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tracking {
    Origin(String),
    Fork { repository: String, branch: String },
    Pull(u64),
    Unknown,
}

impl Worktree {
    /// The name to look up on origin, including for closed PRs. A branch without tracking
    /// information is proposed under its local name.
    pub(super) fn on_origin(&self) -> Option<&str> {
        match &self.upstream {
            None => self.branch.as_deref(),
            Some(Tracking::Origin(branch)) => Some(branch),
            _ => None,
        }
    }

    pub fn tracks(&self, pull: &PullSummary) -> bool {
        match (&self.upstream, &pull.head_repo) {
            (Some(Tracking::Pull(number)), _) => pull.number == *number,
            (Some(Tracking::Fork { repository, branch }), HeadRepository::Fork(name)) => {
                name.eq_ignore_ascii_case(repository) && *branch == pull.head_ref
            }
            (_, HeadRepository::Here) => self.on_origin() == Some(pull.head_ref.as_str()),
            _ => false,
        }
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
    let remote = |name: &str| Remote::parse(one(&format!("remote.{name}.url")).unwrap_or(name));
    let origin = remote("origin");
    let tracking = |branch: &str, merges: &[&str]| {
        let [reference] = merges else { return None };
        let name = one(&format!("branch.{branch}.remote"))?;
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
