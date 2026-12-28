//! Cloning: what a person pastes (a provider's page, an SSH URL, `owner/name`), the URL that
//! becomes `origin`, and `git clone` with its progress.
//!
//! HTTPS is the default: it needs no setup, and a GitHub sign-in opens private repositories
//! (see [`crate::auth::git_credential`]). A URL is cloned over the protocol it names. SSH URLs
//! stay exactly as typed (an `ssh` config alias picks the key), and so do URLs on hosts we
//! don't know. [`Source::with_transport`] switches a repository on GitHub, GitLab or Bitbucket.

use std::fmt;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc;
use std::time::Duration;

use crate::env::Env;
use crate::git::{self, GitError};
use crate::remote::{Protocol, Provider, Remote};

/// How git reaches a repository a provider serves both ways.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Transport {
    #[default]
    Https,
    Ssh,
}

/// What to clone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    /// The URL git clones from, and `origin` from then on.
    pub url: String,
    pub remote: Remote,
}

impl Source {
    fn at(url: String) -> Option<Source> {
        Remote::parse(&url).map(|remote| Source { url, remote })
    }

    /// Which way `url` goes, or None for a repository on this computer.
    pub fn transport(&self) -> Option<Transport> {
        match self.remote.protocol {
            Protocol::Https => Some(Transport::Https),
            Protocol::Ssh => Some(Transport::Ssh),
            Protocol::File => None,
        }
    }

    /// Whether the same repository's other URL follows from this one. It doesn't when the URL
    /// says more than the repository (a port, a user, an `ssh` config alias), nor on a host
    /// whose addresses we don't know.
    pub fn can_switch_transport(&self) -> bool {
        let r = &self.remote;
        let host = r.host.to_ascii_lowercase();
        let standard_host = match r.provider {
            Provider::GitHub => host == "github.com",
            Provider::Bitbucket => host == "bitbucket.org",
            Provider::GitLab => !is_ssh_alias_host(&host),
            Provider::Other => false,
        };
        standard_host && r.protocol != Protocol::File && (self.url == r.https_url() || self.url == r.ssh_url())
    }

    /// The same repository over `transport`, or unchanged when it can't be switched.
    pub fn with_transport(&self, transport: Transport) -> Source {
        if !self.can_switch_transport() {
            return self.clone();
        }
        let (protocol, url) = match transport {
            Transport::Https => (Protocol::Https, self.remote.https_url()),
            Transport::Ssh => (Protocol::Ssh, self.remote.ssh_url()),
        };
        Source { url, remote: Remote { protocol, ..self.remote.clone() } }
    }
}

/// What `typed` asks to clone, or None when it isn't a repository URL.
///
/// Takes a page of a repository as the browser shows it (`https://github.com/studio/site/tree/main`,
/// even without `https://`), any SSH URL, and `owner/name` for GitHub.
pub fn source(typed: &str) -> Option<Source> {
    let typed = typed.trim().trim_end_matches('/');
    let scp = typed.split_once(':').is_some_and(|(a, _)| !a.contains('/'));
    if typed.contains("://") || scp {
        Source::at(repository_url(typed))
    } else if typed.split('/').next().is_some_and(|host| host.contains('.')) {
        Source::at(repository_url(&format!("https://{typed}")))
    } else {
        match typed.split('/').collect::<Vec<_>>().as_slice() {
            [owner, name] if !owner.is_empty() && !name.is_empty() => {
                github(&format!("{owner}/{}", name.trim_end_matches(".git")), Transport::default())
            }
            _ => None,
        }
    }
}

/// The GitHub repository `full_name` (`studio/site`) over `transport`.
pub fn github(full_name: &str, transport: Transport) -> Option<Source> {
    Source::at(match transport {
        Transport::Https => format!("https://github.com/{full_name}.git"),
        Transport::Ssh => format!("git@github.com:{full_name}.git"),
    })
}

/// A provider's web page trimmed to its repository: GitHub and Bitbucket pages go
/// `owner/name/…`, GitLab's `group/…/name/-/…`.
fn repository_url(url: &str) -> String {
    let Some((scheme @ ("https" | "http"), rest)) = url.split_once("://") else { return url.to_owned() };
    let Some((host, path)) = rest.split_once('/') else { return url.to_owned() };
    let segments: Vec<&str> = path.split(['?', '#']).next().unwrap_or("").split('/').collect();
    let keep = match Provider::from_host(host) {
        Provider::GitHub | Provider::Bitbucket => 2.min(segments.len()),
        Provider::GitLab => segments.iter().position(|s| *s == "-").unwrap_or(segments.len()),
        Provider::Other => return url.to_owned(),
    };
    let repository = segments[..keep].join("/");
    let git_suffix = if scheme == "https" && !repository.ends_with(".git") { ".git" } else { "" };
    format!("{scheme}://{host}/{repository}{git_suffix}")
}

fn is_ssh_alias_host(host: &str) -> bool {
    let Some((_, tld)) = host.rsplit_once('.') else { return true };
    tld.contains('-') && !tld.starts_with("xn--")
}

/// Where cloning `source` into the folder `into` puts it.
pub fn destination(into: &Path, source: &Source) -> PathBuf {
    into.join(&source.remote.name)
}

/// Why a clone didn't happen.
#[derive(Debug)]
pub enum CloneError {
    /// Something is already there; cloning would mix two repositories.
    Exists(PathBuf),
    Cancelled,
    Io {
        what: &'static str,
        error: std::io::Error,
    },
    Git(GitError),
}

impl fmt::Display for CloneError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CloneError::Exists(path) => write!(f, "{} already exists", path.display()),
            CloneError::Cancelled => write!(f, "the clone was cancelled"),
            CloneError::Io { what, error } => write!(f, "couldn't {what}: {error}"),
            CloneError::Git(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for CloneError {}

/// Clones `url` into `dest`, which must be missing or empty. `progress` hears each step git
/// reports (`Receiving objects 45%`); when `cancelled` turns true, git is stopped and the
/// partial clone removed.
pub fn run(
    env: &Env,
    url: &str,
    dest: &Path,
    progress: &mut dyn FnMut(&str),
    cancelled: &dyn Fn() -> bool,
) -> Result<(), CloneError> {
    env.off_ui_thread(&format_args!("cloning {url}"));
    let occupied = dest.is_file() || std::fs::read_dir(dest).is_ok_and(|mut d| d.next().is_some());
    if occupied {
        return Err(CloneError::Exists(dest.to_path_buf()));
    }
    let parent = dest.parent().unwrap_or(dest);
    std::fs::create_dir_all(parent).map_err(|error| CloneError::Io { what: "make the folder", error })?;
    let dest_arg = dest.to_string_lossy();
    let mut child = git::command(env, parent, &["clone", "--progress", "--", url, &dest_arg])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| CloneError::Git(GitError::Spawn { message: e.to_string() }))?;
    // git reports progress on stderr, redrawing a line with `\r`; a thread reads it so this one
    // can keep checking for a cancel while git waits on the network.
    let (tx, rx) = mpsc::channel::<String>();
    let mut stderr = child.stderr.take();
    let reader = std::thread::spawn(move || {
        let mut said = Vec::new();
        let mut line = Vec::new();
        let mut buf = [0u8; 4096];
        while let Some(n) = stderr.as_mut().and_then(|e| e.read(&mut buf).ok()).filter(|n| *n > 0) {
            for &b in &buf[..n] {
                said.push(b);
                if b == b'\r' || b == b'\n' {
                    tx.send(String::from_utf8_lossy(&line).into_owned()).ok();
                    line.clear();
                } else {
                    line.push(b);
                }
            }
        }
        String::from_utf8_lossy(&said).into_owned()
    });
    let status = loop {
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(line) => {
                if let Some(p) = progress_line(&line) {
                    progress(&p);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                break child.wait().map_err(|error| CloneError::Io { what: "wait for git", error })?;
            }
        }
        if cancelled() {
            child.kill().ok();
            child.wait().ok();
            reader.join().ok();
            std::fs::remove_dir_all(dest).ok();
            return Err(CloneError::Cancelled);
        }
    };
    let said = reader.join().unwrap_or_default();
    if !status.success() {
        return Err(CloneError::Git(GitError::Failed {
            args: format!("clone {url}"),
            code: status.code(),
            stderr: said,
        }));
    }
    Ok(())
}

/// One of git's progress lines as a person reads it: `Receiving objects:  45% (450/1000),
/// 1.20 MiB | 2.3 MiB/s` is `Receiving objects 45%`. None for any other line.
pub fn progress_line(line: &str) -> Option<String> {
    let line = line.trim();
    let line = line.strip_prefix("remote:").unwrap_or(line).trim();
    let (phase, rest) = line.split_once(':')?;
    let pct = rest.trim().split_once('%')?.0.trim();
    pct.parse::<u8>().ok()?;
    Some(format!("{phase} {pct}%"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(typed: &str) -> Option<String> {
        source(typed).map(|s| s.url)
    }

    #[test]
    fn what_people_paste_clones_over_the_protocol_it_names() {
        let https = Some("https://github.com/studio/site.git".to_owned());
        assert_eq!(url("https://github.com/studio/site"), https);
        assert_eq!(url("https://github.com/studio/site.git"), https);
        assert_eq!(url(" https://github.com/studio/site/ "), https);
        assert_eq!(url("https://github.com/studio/site/tree/main/src?tab=readme#top"), https, "a deeper page");
        assert_eq!(url("https://github.com/studio/site?tab=readme"), https);
        assert_eq!(url("github.com/studio/site"), https, "the address bar without https://");
        assert_eq!(url("studio/site"), https, "owner/name is on GitHub");
        assert_eq!(url("studio/site.git"), https);
        assert_eq!(
            url("https://gitlab.com/group/sub/infra/-/tree/main"),
            Some("https://gitlab.com/group/sub/infra.git".to_owned())
        );
        assert_eq!(
            url("https://bitbucket.org/team/payments-api/src/main/"),
            Some("https://bitbucket.org/team/payments-api.git".to_owned())
        );
        for as_typed in [
            // An alias picks the key, a port matters.
            "git@github.com:studio/site.git",
            "git@github.com-work:studio/site.git",
            "ssh://git@host.example:2222/a/b.git",
            // Never upgraded: a server on plain HTTP may have nothing on HTTPS.
            "http://github.com/studio/site",
            "http://gitlab.example.com/ops/tf.git",
            // Bitbucket's own Clone button names the person.
            "https://ana@bitbucket.org/team/payments-api.git",
            "https://gitlab.example.com:8443/ops/tf.git",
            "https://git.example.com/a/b.git",
            "file:///srv/git/site.git",
        ] {
            assert_eq!(url(as_typed).as_deref(), Some(as_typed));
        }
        assert_eq!(
            url("http://gitlab.example.com/ops/tf/-/tree/main").as_deref(),
            Some("http://gitlab.example.com/ops/tf"),
            "a page is trimmed to its repository over plain HTTP too"
        );
        assert_eq!(source("https://github.com/studio/site").map(|s| s.remote.name), Some("site".to_owned()));
        for nothing in ["", "site", "a/b/c", "not a url", "/site", "studio/"] {
            assert_eq!(url(nothing), None, "{nothing:?}");
        }
    }

    #[test]
    fn a_repository_switches_between_https_and_ssh_where_both_addresses_are_known() {
        for (https, ssh) in [
            ("https://github.com/studio/site.git", "git@github.com:studio/site.git"),
            ("https://bitbucket.org/team/payments-api.git", "git@bitbucket.org:team/payments-api.git"),
            ("https://gitlab.com/group/sub/infra.git", "git@gitlab.com:group/sub/infra.git"),
            ("https://gitlab.example.com/ops/tf.git", "git@gitlab.example.com:ops/tf.git"),
        ] {
            let (over_https, over_ssh) = (source(https).unwrap(), source(ssh).unwrap());
            assert_eq!(over_https.transport(), Some(Transport::Https));
            assert_eq!(over_ssh.transport(), Some(Transport::Ssh));
            assert!(over_https.can_switch_transport() && over_ssh.can_switch_transport(), "{https}");
            assert_eq!(over_https.with_transport(Transport::Ssh), over_ssh);
            assert_eq!(over_ssh.with_transport(Transport::Https), over_https);
            assert_eq!(over_ssh.with_transport(Transport::Ssh), over_ssh);
        }
        for only_as_typed in [
            "git@github.com-work:studio/site.git",
            "git@bitbucket.org-work:team/payments-api.git",
            "git@gitlab.com-work:group/infra.git",
            "git@gitlab.example.com-work:ops/tf.git",
            "git@gitlab:group/infra.git",
            "ssh://git@github.com:22/studio/site.git",
            "http://github.com/studio/site.git",
            "https://ana@bitbucket.org/team/payments-api.git",
            "https://gitlab.example.com:8443/ops/tf.git",
            "https://git.example.com/a/b.git",
            "git@git.sr.ht:~me/notes",
            "file:///srv/git/site.git",
        ] {
            let source = source(only_as_typed).unwrap();
            assert!(!source.can_switch_transport(), "{only_as_typed}");
            for transport in [Transport::Https, Transport::Ssh] {
                assert_eq!(source.with_transport(transport).url, only_as_typed);
            }
        }
        assert_eq!(source("file:///srv/git/site.git").unwrap().transport(), None);
    }

    #[test]
    fn a_repository_picked_on_github_goes_over_the_transport_asked_for() {
        let url = |transport| github("studio/site", transport).map(|s| s.url);
        assert_eq!(url(Transport::default()).as_deref(), Some("https://github.com/studio/site.git"));
        assert_eq!(url(Transport::Ssh).as_deref(), Some("git@github.com:studio/site.git"));
    }

    #[test]
    fn progress_reads_as_a_phase_and_a_percentage() {
        assert_eq!(
            progress_line("Receiving objects:  45% (450/1000), 1.20 MiB | 2.30 MiB/s").as_deref(),
            Some("Receiving objects 45%")
        );
        assert_eq!(
            progress_line("remote: Counting objects: 100% (5/5), done.").as_deref(),
            Some("Counting objects 100%")
        );
        assert_eq!(progress_line("Cloning into '/home/ana/code/site'..."), None);
        assert_eq!(progress_line("warning: redirecting to https://github.com/x/y.git/"), None);
    }
}
