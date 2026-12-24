//! Account-level queries use the sign-in shown in the app. A process-wide GH_TOKEN used
//! for other forge operations may belong to someone else.

use serde_json::json;

use super::{ForgeError, GitHub, Pages, User, bad, http, nodes, text};
use crate::env::Env;

pub struct GitHubAccount {
    pub user: User,
    client: GitHub,
}

/// A repository the viewer can access, including an organization's or a collaborator's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repository {
    pub full_name: String,
    pub private: bool,
}

/// Both the viewer and the user being queried are the signed-in account. Include organization
/// membership in both filters, including when the account has never contributed to the repo.
const REPOSITORIES: &str = "query CloneRepositories($after: String) {
  viewer {
    login
    repositories(first: 100, after: $after, orderBy: {field: NAME, direction: ASC},
      affiliations: [OWNER, COLLABORATOR, ORGANIZATION_MEMBER],
      ownerAffiliations: [OWNER, COLLABORATOR, ORGANIZATION_MEMBER]) {
      nodes { nameWithOwner isPrivate }
      pageInfo { hasNextPage endCursor }
    }
  }
}";

impl GitHubAccount {
    pub fn new(env: &Env, user: User, token: String) -> Self {
        let client = GitHub::new(&env.forge.github_api, token, String::new(), String::new());
        Self { user, client }
    }

    /// A missing or unreadable picture never prevents signing in. Never send the bearer
    /// token to the host serving the image.
    pub fn avatar(&self, env: &Env) -> Option<Vec<u8>> {
        env.off_ui_thread(&"loading the signed-in account's photo");
        let query = "query ViewerAvatar { viewer { login avatarUrl(size: 80) } }";
        let data = self.client.run("ViewerAvatar", query, &json!({})).ok()?;
        let viewer = &data["viewer"];
        let url = viewer["avatarUrl"].as_str()?;
        if !self.is_viewer(viewer) || !avatar_host(url, &self.client.rest) {
            return None;
        }
        http::avatar(url)
    }

    fn is_viewer(&self, viewer: &serde_json::Value) -> bool {
        viewer["login"].as_str().is_some_and(|login| login.eq_ignore_ascii_case(&self.user.login))
    }

    /// Deliver one page at a time so the first results can be used while the rest arrive.
    /// Returning false from the receiver stops fetching pages when the window goes away.
    pub fn repositories(&self, env: &Env, mut receive: impl FnMut(Vec<Repository>) -> bool) -> Result<(), ForgeError> {
        env.off_ui_thread(&"listing GitHub repositories");
        let mut pages = Pages::default();
        let mut after = None;
        loop {
            let data = self.client.run("CloneRepositories", REPOSITORIES, &json!({ "after": after }))?;
            let viewer = &data["viewer"];
            if !self.is_viewer(viewer) {
                return Err(ForgeError::Api("The GitHub account changed. Sign in again.".to_owned()));
            }
            let page = &viewer["repositories"];
            let mut repositories = Vec::new();
            for node in nodes(page)? {
                let full_name = text(&node["nameWithOwner"])?;
                // This value becomes part of both a git URL and a local destination.
                if !valid_name(&full_name) {
                    return Err(bad("valid GitHub repository name"));
                }
                let private = node["isPrivate"].as_bool().ok_or_else(|| bad("repository visibility"))?;
                repositories.push(Repository { full_name, private });
            }
            after = pages.after(page)?;
            if !receive(repositories) || after.is_none() {
                return Ok(());
            }
        }
    }
}

fn avatar_host(url: &str, api: &str) -> bool {
    url.starts_with("https://avatars.githubusercontent.com/")
        || url.strip_prefix(api).is_some_and(|path| path.starts_with('/'))
}

fn valid_name(full_name: &str) -> bool {
    let Some((owner, name)) = full_name.split_once('/') else { return false };
    [owner, name]
        .into_iter()
        .all(|s| !matches!(s, "" | "." | "..") && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_viewer_photo_is_only_fetched_from_github_or_the_configured_api() {
        let api = "http://127.0.0.1:1234";
        assert!(avatar_host("https://avatars.githubusercontent.com/u/123?v=4&s=80", api));
        assert!(avatar_host("http://127.0.0.1:1234/photo", api));
        for url in [
            "http://127.0.0.1:12345/photo",
            "https://avatars.githubusercontent.com.example.com/bad",
            "file:///photo",
            "https://avatars.githubusercontent.com@other.com/",
        ] {
            assert!(!avatar_host(url, api));
        }
    }

    #[test]
    fn a_repository_is_one_owner_and_one_safe_directory_name() {
        assert!(valid_name("studio-team/.github"));
        for name in ["", "owner", "owner/..", "../repo", "org//repo", "org/repo/path", "/repo", "org/repo:bad"] {
            assert!(!valid_name(name));
        }
    }
}
