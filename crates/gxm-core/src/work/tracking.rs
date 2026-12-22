//! Match checkouts to the repository and ref they track, and to the ones git pushes them to, which
//! can be others. GitHub CLI can record the fork URL directly as a branch's remote, even when git
//! status shows no upstream.

use std::collections::HashMap;
use std::path::Path;

use super::{Local, Worktree};
use crate::env::Env;
use crate::forge::model::{HeadRepository, Pull, PullSummary};
use crate::git::{self, GitError};
use crate::remote::{Provider, Remote};

/// A branch somewhere else, as far as the provider can know it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tracking {
    Origin(String),
    Fork {
        repository: String,
        branch: String,
    },
    Pull(u64),
    /// It's somewhere, but not in a repository we can name, or in several.
    Unknown,
}

impl Local {
    /// The branch of `origin` that `w` is on, as its pull request would name it, or None when its
    /// work goes elsewhere.
    ///
    /// Git often sets a new branch's upstream to the branch it started from.
    /// Only use a different upstream name when it can identify a renamed checkout.
    pub(super) fn on_origin<'w>(&self, w: &'w Worktree, pulls: &[Pull]) -> Option<&'w str> {
        let branch = w.branch.as_deref()?;
        let pushed_here = match &w.push {
            Some(Tracking::Origin(pushed)) if *pushed != self.base => Some(pushed.as_str()),
            _ => None,
        };
        // Its upstream aside, it's where git pushes it, or where a push by its own name would.
        let own = match &w.push {
            Some(Tracking::Fork { .. }) => None,
            _ => pushed_here.or(Some(branch)),
        };
        match &w.upstream {
            None => own,
            Some(Tracking::Origin(upstream)) if upstream == branch => Some(branch),
            Some(Tracking::Origin(upstream)) => {
                if upstream == &self.base
                    || self.worktrees.iter().any(|other| other.branch.as_ref() == Some(upstream))
                    || pulls.iter().any(|p| p.summary.local_branch() == Some(branch))
                {
                    return own;
                }
                let at_head = pulls.iter().any(|p| {
                    p.summary.local_branch() == Some(upstream) && w.head.as_ref() == Some(&p.summary.head_sha)
                });
                if at_head { Some(upstream) } else { own }
            }
            Some(Tracking::Pull(_)) => None,
            // It follows another repository. It's this one's only when git pushes it here.
            Some(Tracking::Fork { .. } | Tracking::Unknown) => pushed_here,
        }
    }

    /// `w` is on `pull`'s branch: the one it follows, or the one git pushes it to. When those are
    /// two pull requests' branches, it's on both.
    pub(super) fn tracks(&self, w: &Worktree, pull: &PullSummary, pulls: &[Pull]) -> bool {
        let is_fork = |t: &Tracking| {
            matches!((t, &pull.head_repo), (Tracking::Fork { repository, branch }, HeadRepository::Fork(name))
                if name.eq_ignore_ascii_case(repository) && *branch == pull.head_ref)
        };
        match (&w.upstream, &w.push) {
            (Some(Tracking::Pull(number)), _) => pull.number == *number,
            (Some(upstream), _) if is_fork(upstream) => true,
            (_, Some(push)) if is_fork(push) => true,
            (_, Some(Tracking::Origin(pushed))) if *pushed != self.base && pull.local_branch() == Some(pushed) => true,
            _ => pull.local_branch().is_some_and(|b| self.on_origin(w, pulls) == Some(b)),
        }
    }

    /// A single PR can have several local aliases. Never pick one by directory order.
    pub(super) fn tracking(&self, pull: &PullSummary, pulls: &[Pull]) -> Option<&Worktree> {
        let mut matches = self.worktrees.iter().filter(|w| self.tracks(w, pull, pulls));
        let first = matches.next()?;
        matches.next().is_none().then_some(first)
    }
}

/// The settings that say where branches come from and go to.
pub(super) struct Config<'a> {
    env: &'a Env,
    repo: &'a Path,
    values: HashMap<String, Vec<String>>,
}

impl<'a> Config<'a> {
    pub(super) fn read(env: &'a Env, repo: &'a Path) -> Result<Config<'a>, GitError> {
        let pattern = r"^(branch\..*\.(remote|merge|pushremote)|remote\..*\.(url|pushurl|push|mirror)|remote\.pushdefault|push\.(default|autosetupremote))$";
        let config = match git::run(env, repo, &["config", "--null", "--get-regexp", pattern]) {
            Err(GitError::Failed { code: Some(1), .. }) => String::new(),
            config => config?,
        };
        let mut values: HashMap<String, Vec<String>> = HashMap::new();
        for pair in config.split_terminator('\0') {
            // A name on its own is a setting turned on.
            let (key, value) = pair.split_once('\n').unwrap_or((pair, "true"));
            values.entry(key.to_owned()).or_default().push(value.to_owned());
        }
        Ok(Config { env, repo, values })
    }

    fn all(&self, key: &str) -> &[String] {
        self.values.get(key).map_or(&[], Vec::as_slice)
    }

    /// The value git goes by when a setting has one: the last.
    fn last(&self, key: &str) -> Option<&str> {
        self.all(key).last().map(String::as_str)
    }

    fn on(&self, key: &str) -> bool {
        self.last(key).is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "true" | "yes" | "on" | "1"))
    }

    /// The repository at `url`, a remote's name or address.
    fn repository(&self, url: &str) -> Option<Remote> {
        let raw = Remote::parse(url);
        if raw.as_ref().is_some_and(|r| r.provider != Provider::Other) {
            return raw;
        }
        // --get-url expands insteadOf aliases without contacting the remote.
        let expanded = git::run(self.env, self.repo, &["ls-remote", "--get-url", "--", url]);
        expanded.ok().and_then(|url| Remote::parse(&url)).or(raw)
    }

    /// The repository remote `name` fetches from. A branch can have an address for its remote.
    fn remote(&self, name: &str) -> Option<Remote> {
        match self.all(&format!("remote.{name}.url")) {
            [url] => self.repository(url),
            _ => self.repository(name),
        }
    }

    /// `branch` of `repository`, against the one `origin` is.
    fn named(&self, repository: Option<Remote>, branch: &str) -> Tracking {
        let (Some(there), Some(origin)) = (repository, self.remote("origin")) else { return Tracking::Unknown };
        if origin.host.is_empty() || !there.host.eq_ignore_ascii_case(&origin.host) {
            return Tracking::Unknown;
        }
        let branch = branch.to_owned();
        if there.owner.eq_ignore_ascii_case(&origin.owner) && there.name.eq_ignore_ascii_case(&origin.name) {
            return Tracking::Origin(branch);
        }
        Tracking::Fork { repository: format!("{}/{}", there.owner, there.name), branch }
    }

    /// The branch `branch` is set to follow, or None when it follows none.
    pub(super) fn upstream(&self, branch: &str) -> Option<Tracking> {
        let [reference] = self.all(&format!("branch.{branch}.merge")) else {
            return self.last(&format!("branch.{branch}.merge")).map(|_| Tracking::Unknown);
        };
        let Some(name) = self.last(&format!("branch.{branch}.remote")) else { return Some(Tracking::Unknown) };
        if name == "." {
            return Some(Tracking::Origin(branch.to_owned()));
        }
        if let ("origin", Some(id)) = (name, reference.strip_prefix("refs/pull/")) {
            let id = id.strip_suffix("/head").and_then(|id| id.parse().ok());
            return Some(id.map_or(Tracking::Unknown, Tracking::Pull));
        }
        let Some(followed) = reference.strip_prefix("refs/heads/") else { return Some(Tracking::Unknown) };
        Some(if name == "origin" {
            Tracking::Origin(followed.to_owned())
        } else {
            self.named(self.remote(name), followed)
        })
    }

    /// Where a bare `git push` on `branch` sends it, or None when git would refuse, or push
    /// something else. `@{push}` says the same, but only of remotes with a name that keep a copy
    /// of their branches here.
    pub(super) fn push(&self, branch: &str) -> Option<Tracking> {
        let (name, reference) = self.push_ref(branch)?;
        let Some(there) = reference.strip_prefix("refs/heads/") else { return Some(Tracking::Unknown) };
        let to = match self.all(&format!("remote.{name}.pushurl")) {
            [] if self.all(&format!("remote.{name}.url")).len() > 1 => return Some(Tracking::Unknown),
            [] if name == "origin" => return Some(Tracking::Origin(there.to_owned())),
            [] => self.remote(name),
            [url] => self.repository(url),
            // It goes to each of them.
            _ => return Some(Tracking::Unknown),
        };
        Some(self.named(to, there))
    }

    /// The remote and the ref there that a bare `git push` on `branch` updates, by the same rules
    /// as git's own `push`.
    fn push_ref(&self, branch: &str) -> Option<(&str, String)> {
        let of_branch = |key: &str| self.last(&format!("branch.{branch}.{key}"));
        let follows = of_branch("remote");
        let name = of_branch("pushremote").or_else(|| self.last("remote.pushdefault")).or(follows).unwrap_or("origin");
        if name == "." {
            return None;
        }
        let same = format!("refs/heads/{branch}");
        // What the remote says comes before what `push.default` does.
        if self.last(&format!("remote.{name}.push")).is_some() {
            let to = git::run(self.env, self.repo, &["for-each-ref", "--format=%(push:remoteref)", &same]).ok()?;
            return Some(to.trim().to_owned()).filter(|to| !to.is_empty()).map(|to| (name, to));
        }
        if self.on(&format!("remote.{name}.mirror")) {
            return Some((name, same));
        }
        let upstream = match self.all(&format!("branch.{branch}.merge")) {
            [] if self.on("push.autosetupremote") => Some(same.as_str()),
            [one] if follows.is_some() => Some(one.as_str()),
            _ => None,
        };
        let where_it_follows = name == follows.unwrap_or("origin");
        let to = match self.last("push.default").unwrap_or("simple") {
            "nothing" => None,
            "matching" | "current" => Some(same.as_str()),
            "upstream" | "tracking" => upstream.filter(|_| where_it_follows),
            _ if where_it_follows => upstream.filter(|u| *u == same),
            _ => Some(same.as_str()),
        };
        to.map(|to| (name, to.to_owned()))
    }
}
