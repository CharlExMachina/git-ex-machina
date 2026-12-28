//! Signing in to GitHub with the OAuth device flow (the person approves a one-time code on
//! github.com, as `gh auth login` does), who is signed in, and signing out. The token is kept
//! in the Keychain ([`secrets`]); the account beside it, in `accounts.json`, so the window can
//! say who's signed in without asking the network.
//!
//! A token the process environment gives (`GH_TOKEN`, see [`crate::env::ForgeAccess`]) comes
//! first; a sign-in's token is used when there's none. Git gets the same token for GitHub over
//! HTTPS, by asking us for it ([`git_credential`]).

use std::fmt;
use std::io::{BufRead, Write};
use std::time::Duration;

use serde::Deserialize;

use crate::env::Env;
use crate::forge::github::GitHub;
use crate::forge::model::User;
use crate::forge::{Forge, ForgeError, http};
use crate::secrets;

/// git-ex-machina's OAuth App. Public by design: the device flow needs no secret.
pub const CLIENT_ID: &str = "Ov23liYCFf3FCirGMPGF";
/// What the token may do: repositories (code, pull requests, reviews, checks; private ones too)
/// and reading which organisations the person is in.
pub const SCOPES: &str = "repo read:org";
/// [`SCOPES`] and deleting repositories, which GitHub keeps apart: asked for only when the
/// person deletes one.
pub const DELETE_SCOPES: &str = "repo read:org delete_repo";
/// The host the token is for, as the Keychain and `accounts.json` file it.
pub const HOST: &str = "github.com";

/// What GitHub hands out to start a sign-in.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DeviceCode {
    pub device_code: String,
    /// What the person types on github.com: `WDJB-MJHT`.
    pub user_code: String,
    /// Where they type it: `https://github.com/login/device`.
    pub verification_uri: String,
    /// Seconds until the code expires.
    pub expires_in: u64,
    /// Seconds to wait between asks.
    pub interval: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum AuthError {
    /// The person declined on github.com.
    Declined,
    /// The code ran out before it was entered.
    Expired,
    Cancelled,
    /// GitHub no longer accepts the saved token (revoked, expired).
    BadToken,
    /// GitHub couldn't be reached, or said no.
    GitHub(ForgeError),
    Store(String),
}

impl fmt::Display for AuthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AuthError::Declined => write!(f, "the sign-in was declined on GitHub"),
            AuthError::Expired => write!(f, "the code expired before it was entered"),
            AuthError::Cancelled => write!(f, "the sign-in was cancelled"),
            AuthError::BadToken => write!(f, "GitHub no longer accepts the saved sign-in"),
            AuthError::GitHub(e) => write!(f, "GitHub: {e}"),
            AuthError::Store(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for AuthError {}

/// Asks GitHub for a one-time code to sign in with.
pub fn start(env: &Env) -> Result<DeviceCode, AuthError> {
    start_with(env, SCOPES)
}

/// Asks GitHub for a one-time code for a token that may do what `scopes` grant.
pub fn start_with(env: &Env, scopes: &str) -> Result<DeviceCode, AuthError> {
    env.off_ui_thread(&"asking GitHub for a sign-in code");
    let url = format!("{}/login/device/code", env.forge.github_web);
    let answer = http::post_form(&url, &[("client_id", CLIENT_ID), ("scope", scopes)]).map_err(AuthError::GitHub)?;
    serde_json::from_value(answer.clone()).map_err(|_| refusal(&answer))
}

/// Waits for the person to enter `code` on github.com, asking every `interval` seconds as GitHub
/// asks, and returns the token. Stops when `cancelled` turns true.
pub fn wait(env: &Env, code: &DeviceCode, cancelled: &dyn Fn() -> bool) -> Result<String, AuthError> {
    env.off_ui_thread(&"waiting for the sign-in on GitHub");
    let url = format!("{}/login/oauth/access_token", env.forge.github_web);
    let mut interval = code.interval.max(1);
    let mut waited = 0;
    loop {
        // Sleep in short steps, so a cancel lands quickly.
        for _ in 0..interval * 10 {
            if cancelled() {
                return Err(AuthError::Cancelled);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        waited += interval;
        let answer = http::post_form(
            &url,
            &[
                ("client_id", CLIENT_ID),
                ("device_code", code.device_code.as_str()),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ],
        )
        .map_err(AuthError::GitHub)?;
        if let Some(token) = answer["access_token"].as_str() {
            return Ok(token.to_owned());
        }
        match answer["error"].as_str() {
            Some("authorization_pending") if waited < code.expires_in => {}
            Some("slow_down") => interval += 5,
            Some("authorization_pending" | "expired_token") => return Err(AuthError::Expired),
            Some("access_denied") => return Err(AuthError::Declined),
            _ => return Err(refusal(&answer)),
        }
    }
}

/// GitHub's own words for a refusal: `error_description`, else `error`.
fn refusal(answer: &serde_json::Value) -> AuthError {
    let said = answer["error_description"]
        .as_str()
        .or_else(|| answer["error"].as_str())
        .unwrap_or("an answer we don't understand");
    AuthError::GitHub(ForgeError::Api(said.to_owned()))
}

/// Who `token` belongs to.
pub fn whoami(env: &Env, token: &str) -> Result<User, AuthError> {
    env.off_ui_thread(&"asking GitHub who's signed in");
    match GitHub::new(&env.forge.github_api, token.to_owned(), String::new(), String::new()).viewer() {
        Ok(user) => Ok(user),
        Err(ForgeError::Status(401)) => Err(AuthError::BadToken),
        Err(e) => Err(AuthError::GitHub(e)),
    }
}

/// Keeps a new sign-in: the token in the Keychain, the account in `accounts.json`.
pub fn remember(env: &Env, account: &User, token: &str) -> Result<(), AuthError> {
    secrets::save(env, HOST, token).map_err(|e| AuthError::Store(e.to_string()))?;
    write_account(env, Some(account))
}

/// Who's signed in, as last remembered; no network.
pub fn signed_in(env: &Env) -> Option<User> {
    env.off_ui_thread(&"reading accounts.json");
    let text = std::fs::read_to_string(env.config_dir.join("accounts.json")).ok()?;
    let mut all: std::collections::BTreeMap<String, User> = serde_json::from_str(&text).ok()?;
    all.remove(HOST)
}

/// The saved token, if there's a sign-in.
pub fn token(env: &Env) -> Result<Option<String>, AuthError> {
    secrets::load(env, HOST).map_err(|e| AuthError::Store(e.to_string()))
}

/// Who's signed in and their token, as last remembered; no network. None without a sign-in.
pub fn stored(env: &Env) -> Option<(User, String)> {
    let account = signed_in(env)?;
    token(env).ok().flatten().map(|token| (account, token))
}

/// Forgets the sign-in: the token and the account. GitHub keeps the authorisation until the
/// person revokes it in their settings, as with `gh`.
pub fn sign_out(env: &Env) -> Result<(), AuthError> {
    secrets::delete(env, HOST).map_err(|e| AuthError::Store(e.to_string()))?;
    write_account(env, None)
}

/// Answers git as its credential helper (gitcredentials(7)): asked to `get` a credential for the
/// GitHub this environment signs in to, writes the sign-in's token. Any other host gets no
/// answer, and git moves on. Git also tells a helper what to `store` and `erase`; signing in and
/// out does that here.
pub fn git_credential(
    env: &Env,
    action: &str,
    input: &mut dyn BufRead,
    output: &mut dyn Write,
) -> Result<(), AuthError> {
    if action != "get" {
        return Ok(());
    }
    let broken = |e: std::io::Error| AuthError::Store(format!("couldn't answer git: {e}"));
    let (mut protocol, mut host) = (String::new(), String::new());
    for line in input.lines() {
        let line = line.map_err(broken)?;
        match line.split_once('=') {
            Some(("protocol", value)) => value.clone_into(&mut protocol),
            Some(("host", value)) => value.clone_into(&mut host),
            _ if line.is_empty() => break,
            _ => {}
        }
    }
    let Some((scheme, rest)) = env.forge.github_web.split_once("://") else { return Ok(()) };
    let authority = rest.split('/').next().unwrap_or(rest);
    if !protocol.eq_ignore_ascii_case(scheme) || !host.eq_ignore_ascii_case(authority) {
        return Ok(());
    }
    let token = env.forge.github_token.clone().or_else(|| token(env).ok().flatten());
    // A line break would let the token write lines of its own into the answer.
    let Some(token) = token.filter(|t| !t.is_empty() && !t.contains(['\r', '\n'])) else { return Ok(()) };
    write!(output, "protocol={protocol}\nhost={host}\nusername=x-access-token\npassword={token}\n").map_err(broken)
}

fn write_account(env: &Env, account: Option<&User>) -> Result<(), AuthError> {
    let path = env.config_dir.join("accounts.json");
    env.off_ui_thread(&format_args!("writing {}", path.display()));
    let store = |e: &dyn fmt::Display| AuthError::Store(format!("couldn't save {}: {e}", path.display()));
    let mut all: std::collections::BTreeMap<String, User> =
        std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    match account {
        Some(a) => all.insert(HOST.to_owned(), a.clone()),
        None => all.remove(HOST),
    };
    std::fs::create_dir_all(&env.config_dir).map_err(|e| store(&e))?;
    let text = serde_json::to_string_pretty(&all).map_err(|e| store(&e))?;
    std::fs::write(&path, text + "\n").map_err(|e| store(&e))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(env: &Env, action: &str, request: &str) -> String {
        let mut answer = Vec::new();
        git_credential(env, action, &mut request.as_bytes(), &mut answer).unwrap();
        String::from_utf8(answer).unwrap()
    }

    #[test]
    fn git_gets_the_sign_in_for_github_and_nothing_for_anyone_else() {
        let home = tempfile::tempdir().unwrap();
        let mut env = Env::sandbox(home.path(), jiff::Timestamp::UNIX_EPOCH);
        let github = "protocol=https\nhost=github.com\nwwwauth[]=Basic realm=\"GitHub\"\n\n";
        assert_eq!(asked(&env, "get", github), "", "signed out");

        let ana = User { login: "ana-ruiz".to_owned(), name: "Ana Ruiz".to_owned() };
        remember(&env, &ana, "saved-token").unwrap();
        let answer =
            |token: &str| format!("protocol=https\nhost=github.com\nusername=x-access-token\npassword={token}\n");
        assert_eq!(asked(&env, "get", github), answer("saved-token"));
        assert_eq!(asked(&env, "get", "protocol=https\nhost=github.com"), answer("saved-token"), "no blank line");
        assert_eq!(
            asked(&env, "get", "protocol=HTTPS\nhost=GitHub.com\n\n"),
            answer("saved-token").replace("protocol=https\nhost=github.com", "protocol=HTTPS\nhost=GitHub.com")
        );

        for elsewhere in [
            "protocol=http\nhost=github.com\n\n",
            "protocol=https\nhost=gitlab.com\n\n",
            "protocol=https\nhost=github.com.example.com\n\n",
            "protocol=https\nhost=github.com:8443\n\n",
            "protocol=https\n\nhost=github.com\n",
            "host=github.com\n\n",
            "",
        ] {
            assert_eq!(asked(&env, "get", elsewhere), "", "{elsewhere:?}");
        }

        // Git reports what worked and what didn't; the sign-in is kept either way.
        for action in ["store", "erase", "something-new"] {
            assert_eq!(asked(&env, action, github), "");
        }
        assert_eq!(token(&env), Ok(Some("saved-token".to_owned())));

        // The environment's token comes first.
        env.forge.github_token = Some("environment-token".to_owned());
        assert_eq!(asked(&env, "get", github), answer("environment-token"));
        for unusable in ["", "two\nlines", "carriage\rreturn"] {
            env.forge.github_token = Some(unusable.to_owned());
            assert_eq!(asked(&env, "get", github), "", "{unusable:?}");
        }

        // A world's GitHub is on a port of its own.
        env.forge.github_token = Some("environment-token".to_owned());
        env.forge.github_web = "http://127.0.0.1:4000/".to_owned();
        assert!(asked(&env, "get", "protocol=http\nhost=127.0.0.1:4000\n\n").contains("password=environment-token"));
        assert_eq!(asked(&env, "get", "protocol=http\nhost=127.0.0.1:4001\n\n"), "");
        assert_eq!(asked(&env, "get", github), "");
    }
}
