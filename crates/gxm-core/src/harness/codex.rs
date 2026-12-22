//! Codex, through `codex app-server`: JSON-RPC over stdio, one JSON object per line (no
//! `"jsonrpc"` field), as T3 Code's `CodexAdapter.ts` drives it. A session says `initialize`,
//! then `initialized`; `thread/start` (or `thread/resume`) opens a thread in the session's
//! folder and `turn/start` gives it each prompt ([`conversation`]). Codex asks the person
//! through requests of its own: approvals, permissions, MCP elicitations, questions ([`asks`]).
//!
//! Its health check follows T3 Code's `CodexProvider.ts`: the same handshake, then
//! `account/read`; the version is in `initialize`'s user agent. Its catalog is `model/list` and
//! `configRequirements/read`, read on request from a server of its own.

mod asks;
mod children;
mod conversation;
mod failure;
mod files;
mod history;
mod inspect;
mod notices;
mod plan;
mod tools;
mod turn;

use std::path::Path;

use serde_json::{Value, json};

use super::probe::{self, Fault};
use super::session::Protocol;
use super::{Auth, Catalog, Driver, Harness, HarnessStatus, Model, RuntimeMode, Start};
use crate::env::Env;

pub struct Codex;

pub const SIGNED_OUT: &str = "Codex CLI is not authenticated. Run `codex login` and try again.";

/// The requests a probe or a catalog read makes, by id.
const INITIALIZE: u64 = 1;
const ACCOUNT_READ: u64 = 2;
const REQUIREMENTS_READ: u64 = 2;
/// The first `model/list` page; each page after it takes the next id.
const MODEL_LIST: u64 = 3;

impl Driver for Codex {
    fn harness(&self) -> Harness {
        Harness::Codex
    }

    fn capabilities(&self) -> super::Capabilities {
        super::Capabilities::CODEX
    }

    fn modes(&self) -> &'static [RuntimeMode] {
        &RuntimeMode::ALL
    }

    fn archive(&self) -> Option<&dyn super::Archive> {
        Some(self)
    }

    fn name(&self) -> &'static str {
        "Codex"
    }

    fn binary(&self) -> &'static str {
        "codex"
    }

    fn login_args(&self) -> &'static [&'static str] {
        &["login"]
    }

    fn login_flags(&self) -> &'static [&'static str] {
        &["--device-auth"]
    }

    fn account_variables(&self) -> &'static [&'static str] {
        &[
            "OPENAI_API_KEY",
            "CODEX_API_KEY",
            "CODEX_ACCESS_TOKEN",
            "OPENAI_IDENTITY_TOKEN_FILE",
            "OPENAI_IDENTITY_TOKEN_SOURCE",
            "OPENAI_BASE_URL",
        ]
    }

    fn config_binding(&self) -> super::ConfigBinding {
        super::ConfigBinding::Environment("CODEX_HOME")
    }

    fn install_command(&self) -> &'static str {
        "npm install -g @openai/codex"
    }

    fn probe(&self, env: &Env, program: &Path) -> HarnessStatus {
        let mut s = HarnessStatus {
            harness: Harness::Codex,
            path: Some(program.to_path_buf()),
            version: None,
            auth: Auth::Unknown,
            problem: None,
        };
        let (mut version, mut account) = (None, None);
        let opening = vec![request(INITIALIZE, "initialize", client())];
        let asked = probe::converse(env, program, &["app-server"], opening, probe::AUTH_TIMEOUT, |line| {
            let Some(v) = response(line) else { return (Vec::new(), false) };
            match v["id"].as_u64() {
                Some(INITIALIZE) => match refusal(&v).filter(|_| !already_initialized(&v)) {
                    Some(why) => {
                        account = Some(Account::Unreadable(why));
                        (Vec::new(), true)
                    }
                    None => {
                        version = v["result"]["userAgent"].as_str().and_then(probe::parse_version);
                        (vec![initialized(), request(ACCOUNT_READ, "account/read", json!({}))], false)
                    }
                },
                Some(ACCOUNT_READ) => {
                    account = Some(Account::read(&v));
                    (Vec::new(), true)
                }
                _ => (Vec::new(), false),
            }
        });
        // Without the app-server, the version still says what's installed.
        s.version = version.or_else(|| {
            probe::version(env, program, probe::VERSION_TIMEOUT).ok().as_deref().and_then(probe::parse_version)
        });
        match (asked, account) {
            (Ok(()), Some(Account::SignedIn(who))) => s.auth = Auth::SignedIn(who),
            (Ok(()), Some(Account::SignedOut)) => {
                s.auth = Auth::SignedOut;
                s.problem = Some(SIGNED_OUT.to_owned());
            }
            // Codex couldn't say who's signed in, which isn't the same as someone being signed in.
            (Ok(()), Some(Account::Unreadable(why))) => {
                s.problem = Some(format!("Codex app-server provider probe failed: {why}."));
            }
            (Err(Fault::Timeout), _) => {
                s.problem = Some("Timed out while checking Codex app-server provider status.".to_owned());
            }
            (Err(Fault::Spawn(_)), _) => s.problem = Some(unstartable(program)),
            (Err(Fault::Exited(_, said)), _) => {
                let why = probe::last_words(&said).unwrap_or_else(|| "it exited".to_owned());
                s.problem = Some(format!("Codex app-server provider probe failed: {why}."));
            }
            (Ok(()), None) => s.problem = Some("Codex app-server provider probe failed: no answer.".to_owned()),
        }
        s
    }

    /// Codex's models, from every `model/list` page, and the runtime modes its managed
    /// requirements allow, as T3 Code's `CodexProvider.ts` reads them.
    fn catalog(&self, env: &Env, program: &Path) -> Result<Catalog, String> {
        let mut models: Vec<(bool, Model)> = Vec::new();
        let mut modes: Option<Vec<RuntimeMode>> = None;
        let (mut page, mut listed, mut failed) = (MODEL_LIST, false, None);
        let opening = vec![request(INITIALIZE, "initialize", client())];
        let asked = probe::converse(env, program, &["app-server"], opening, probe::AUTH_TIMEOUT, |line| {
            let Some(v) = response(line) else { return (Vec::new(), false) };
            let id = v["id"].as_u64();
            let refused = refusal(&v);
            if id == Some(INITIALIZE) {
                if let Some(why) = refused.filter(|_| !already_initialized(&v)) {
                    failed = Some(why);
                    return (Vec::new(), true);
                }
                let requirements = json!({ "id": REQUIREMENTS_READ, "method": "configRequirements/read" });
                let first = request(page, "model/list", json!({}));
                return (vec![initialized(), requirements.to_string(), first], false);
            }
            if id == Some(REQUIREMENTS_READ) {
                // A Codex that can't say what's required leaves every mode to the person.
                modes = Some(allowed_modes(&v["result"]).unwrap_or_else(|| RuntimeMode::ALL.into()));
            } else if id == Some(page) {
                if let Some(why) = refused {
                    failed = Some(why);
                    return (Vec::new(), true);
                }
                models.extend(listed_models(&v["result"]));
                match v["result"]["nextCursor"].as_str().filter(|c| !c.is_empty()) {
                    Some(cursor) => {
                        page += 1;
                        return (vec![request(page, "model/list", json!({ "cursor": cursor }))], false);
                    }
                    None => listed = true,
                }
            }
            (Vec::new(), listed && modes.is_some())
        });
        match (asked, failed) {
            (_, Some(why)) => Err(format!("Codex couldn't list its models: {why}")),
            (Ok(()), None) => {
                // Codex's default comes first, where a picker starts.
                models.sort_by_key(|(default, _)| !default);
                let models = models.into_iter().map(|(_, m)| m).collect();
                Ok(Catalog { models, modes: modes.unwrap_or_else(|| RuntimeMode::ALL.into()) })
            }
            (Err(Fault::Timeout), None) => Err("Timed out while reading Codex's models.".to_owned()),
            (Err(Fault::Spawn(_)), None) => Err(unstartable(program)),
            (Err(Fault::Exited(_, said)), None) => {
                let why = probe::last_words(&said).unwrap_or_else(|| "it exited".to_owned());
                Err(format!("Codex couldn't list its models: {why}"))
            }
        }
    }

    fn prepare(&self, env: &Env, program: &Path, start: &Start, ongoing: bool) -> Result<super::Prepared, String> {
        if ongoing
            || start.planning
            || start.model.is_some()
            || start.effort.is_some()
            || start.mode != RuntimeMode::ApprovalRequired
        {
            let catalog = self.catalog(env, program)?;
            catalog.validate(start.model.as_deref(), start.effort.as_deref(), start.mode)?;
            if start.planning && !catalog.modes.contains(&RuntimeMode::ApprovalRequired) {
                return Err("This profile does not offer supervised planning.".into());
            }
            return Ok(conversation(start, Some(catalog)));
        }
        Ok(self.launch(start))
    }

    fn launch(&self, start: &Start) -> (Vec<String>, Box<dyn Protocol>) {
        conversation(start, None)
    }
}

fn conversation(start: &Start, catalog: Option<Catalog>) -> super::Prepared {
    // The thread is scoped to the folder as the filesystem names it, which is how Codex
    // reports it back.
    let cwd = std::fs::canonicalize(&start.dir).unwrap_or_else(|_| start.dir.clone());
    (vec!["app-server".to_owned()], Box::new(conversation::Conversation::new(start, cwd, catalog)))
}

/// Who's signed in, from `account/read`.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Account {
    /// As whom, when Codex says.
    SignedIn(Option<String>),
    SignedOut,
    /// Codex refused the question, or its answer couldn't be read.
    Unreadable(String),
}

impl Account {
    fn read(v: &Value) -> Account {
        if let Some(why) = refusal(v) {
            return Account::Unreadable(why);
        }
        let r = &v["result"];
        let Some(requires_openai) = r["requiresOpenaiAuth"].as_bool() else {
            return Account::Unreadable("its account answer was unreadable".to_owned());
        };
        match &r["account"] {
            Value::Null if requires_openai => Account::SignedOut,
            // Another model provider, which needs no OpenAI sign-in.
            Value::Null => Account::SignedIn(None),
            a => match a["type"].as_str() {
                Some(kind) => Account::SignedIn(label(kind, a)),
                None => Account::Unreadable("its account answer was unreadable".to_owned()),
            },
        }
    }
}

/// Who's signed in, as T3 Code's `codexAccountAuthLabel` says it, but by email for ChatGPT.
fn label(kind: &str, account: &Value) -> Option<String> {
    match kind {
        "apiKey" => Some("OpenAI API key".to_owned()),
        "amazonBedrock" => Some("Amazon Bedrock".to_owned()),
        "gcp" => Some("Google Cloud Vertex AI".to_owned()),
        "chatgpt" => account["email"].as_str().map(str::to_owned).or_else(|| Some("ChatGPT".to_owned())),
        _ => None,
    }
}

/// The models on one `model/list` page, each with whether it's Codex's default. Its slug
/// (`model`) is what `turn/start` takes.
fn listed_models(result: &Value) -> Vec<(bool, Model)> {
    let data = result["data"].as_array().into_iter().flatten();
    data.filter(|m| m["hidden"].as_bool() != Some(true))
        .filter_map(|m| {
            let id = m["model"].as_str().or(m["id"].as_str())?.to_owned();
            let name = m["displayName"].as_str().unwrap_or(&id).to_owned();
            let efforts = m["supportedReasoningEfforts"].as_array().into_iter().flatten();
            let efforts = efforts.filter_map(|e| e["reasoningEffort"].as_str().map(str::to_owned)).collect();
            Some((m["isDefault"].as_bool() == Some(true), Model { id, name, efforts }))
        })
        .collect()
}

/// The modes whose sandbox Codex's managed requirements allow, as T3 Code's
/// `codexSupportedRuntimeModes` reads them: None when nothing is required.
fn allowed_modes(result: &Value) -> Option<Vec<RuntimeMode>> {
    let sandbox = result["requirements"]["allowedSandboxModes"].as_array();
    let approvals = result["requirements"]["allowedApprovalPolicies"].as_array();
    if sandbox.is_none() && approvals.is_none() {
        return None;
    }
    Some(
        RuntimeMode::ALL
            .into_iter()
            .filter(|mode| {
                let policy = policy(*mode);
                sandbox.is_none_or(|items| items.iter().any(|v| v == policy.sandbox_mode))
                    && approvals.is_none_or(|items| items.contains(&policy.approval))
            })
            .collect(),
    )
}

/// What Codex is told for a runtime mode, as T3 Code's `codexRuntimeModeTurnDefaults` sets it.
/// Codex applies it itself: it asks only what the mode leaves to a person.
struct Policy {
    approval: Value,
    reviewer: &'static str,
    sandbox: Value,
    /// The sandbox by its config name, as `configRequirements/read` lists them.
    sandbox_mode: &'static str,
}

fn policy(mode: RuntimeMode) -> Policy {
    match mode {
        RuntimeMode::ApprovalRequired => Policy {
            approval: json!("untrusted"),
            reviewer: "user",
            sandbox: json!({ "type": "readOnly" }),
            sandbox_mode: "read-only",
        },
        RuntimeMode::AutoAcceptEdits => Policy {
            approval: json!("on-request"),
            reviewer: "user",
            sandbox: json!({ "type": "workspaceWrite" }),
            sandbox_mode: "workspace-write",
        },
        RuntimeMode::Auto => Policy {
            approval: json!("on-request"),
            reviewer: "auto_review",
            sandbox: json!({ "type": "workspaceWrite" }),
            sandbox_mode: "workspace-write",
        },
        // `never` would also refuse MCP elicitations before anyone sees them.
        RuntimeMode::FullAccess => Policy {
            approval: json!({ "granular": {
                "mcp_elicitations": true,
                "request_permissions": false,
                "rules": false,
                "sandbox_approval": false,
                "skill_approval": false,
            }}),
            reviewer: "user",
            sandbox: json!({ "type": "dangerFullAccess" }),
            sandbox_mode: "danger-full-access",
        },
    }
}

/// Who's asking, for `initialize`.
fn client() -> Value {
    let info = json!({ "name": "git-ex-machina", "title": "git-ex-machina", "version": env!("CARGO_PKG_VERSION") });
    json!({ "clientInfo": info })
}

fn request(id: u64, method: &str, params: Value) -> String {
    let mut request = json!({ "id": id, "method": method });
    request["params"] = params;
    request.to_string()
}

fn initialized() -> String {
    json!({ "method": "initialized" }).to_string()
}

/// A line that answers a request: it has an id and no method.
fn response(line: &str) -> Option<Value> {
    serde_json::from_str::<Value>(line).ok().filter(|v| v.get("id").is_some() && v.get("method").is_none())
}

/// Why Codex refused a request, when it did.
fn refusal(v: &Value) -> Option<String> {
    let e = v.get("error")?;
    Some(e["message"].as_str().filter(|m| !m.trim().is_empty()).unwrap_or("Codex refused the request").to_owned())
}

/// A second `initialize` on a shared server is refused this way, and is fine.
fn already_initialized(v: &Value) -> bool {
    v["error"]["code"].as_i64() == Some(-32600)
        && v["error"]["message"].as_str().is_some_and(|m| m.contains("lready initialized"))
}

fn unstartable(program: &Path) -> String {
    format!("Could not start Codex CLI (`{}`). Make sure it exists and can be run.", program.display())
}

#[cfg(test)]
mod ask_tests;
#[cfg(test)]
mod failure_tests;
#[cfg(test)]
mod tests;
